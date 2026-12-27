import { describe, expect, it } from "vitest";
import { ImportFormat } from "@/lib/constants";
import type { InterpretedActivity, InterpretedStatement } from "@/lib/types";
import { computeFieldMappings } from "../hooks/use-import-mapping";
import { getActivityImportProfileForAccountType } from "./activity-import-profile";
import { createDefaultActivityMapping } from "./default-activity-template";
import { validateDraft } from "./draft-utils";
import {
  CALCULATED_UNIT_PRICE,
  FIXED_ACTIVITY_TYPE_PREFIX,
  calculateUnitPrice,
  fixedActivityType,
  importFieldMapped,
  readMappedValue,
} from "./mapping-values";
import { draftsFromStatement, type StatementDraftContext } from "./statement-drafts";

const config = {
  dateFormat: "auto",
  decimalSeparator: ",",
  thousandsSeparator: ".",
  defaultCurrency: "EUR",
};
const headers = [
  "Fecha de la orden",
  "ISIN",
  "Importe estimado",
  "Nº de participaciones",
  "Estado",
];
const row = ["01/10/2026", "IE000ZYRH0Q7", "100,00", "4,000", "Finalizada"];

describe("auto-mapping without a dedicated importer", () => {
  it("maps Spanish fund orders and offers a calculated unit price", () => {
    const fields = computeFieldMappings(headers);
    expect(fields).toMatchObject({
      date: headers[0],
      isin: "ISIN",
      amount: "Importe estimado",
      quantity: headers[3],
      unitPrice: CALCULATED_UNIT_PRICE,
    });
    expect(importFieldMapped(ImportFormat.SYMBOL, fields, headers)).toBe(true);
  });

  it("preserves fixed choices in saved templates and yields to a supplied price column", () => {
    const saved = {
      activityType: FIXED_ACTIVITY_TYPE_PREFIX + "SELL",
      unitPrice: CALCULATED_UNIT_PRICE,
    };
    expect(computeFieldMappings(headers, saved)).toMatchObject(saved);
    expect(computeFieldMappings([...headers, "unitPrice"]).unitPrice).toBe("unitPrice");
  });

  it("keeps the cash-account import profile without a unit price field", () => {
    const cashHeaders = ["Fecha de operación", "Fecha de valor", "Concepto", "Importe", "Divisa"];
    const profile = getActivityImportProfileForAccountType("CASH");
    const mapping = {
      ...createDefaultActivityMapping("cash", profile),
      fieldMappings: computeFieldMappings(cashHeaders, {}, profile),
    };
    expect(mapping.fieldMappings.unitPrice).toBeUndefined();
  });

  it("reads the calculated price with the file's separators", () => {
    const mapping = {
      ...createDefaultActivityMapping("funds"),
      fieldMappings: computeFieldMappings(headers),
    };
    expect(
      readMappedValue(
        Object.fromEntries(headers.map((h, i) => [h, row[i]])),
        ImportFormat.UNIT_PRICE,
        mapping.fieldMappings,
        config,
      ),
    ).toBe("25,000000000000");
  });

  it("rejects unknown fixed types", () => {
    expect(fixedActivityType(FIXED_ACTIVITY_TYPE_PREFIX + "UNKNOWN")).toBeUndefined();
  });

  it("rounds decimal division deterministically and rejects missing or zero operands", () => {
    expect(calculateUnitPrice("0.3", "0.1")).toBe("3.000000000000");
    expect(calculateUnitPrice("1", "3")).toBe("0.333333333333");
    expect(calculateUnitPrice("2", "3")).toBe("0.666666666667");
    expect(calculateUnitPrice("1e2", "4")).toBe("25.000000000000");
    for (const quantity of [undefined, "0", "invalid", "1e100"])
      expect(calculateUnitPrice("100", quantity)).toBeUndefined();
  });
});

function interpreted(overrides: Partial<InterpretedActivity>): InterpretedActivity {
  return {
    sourceRow: 0,
    lineNumber: 1,
    date: "2026-10-01T00:00:00.000Z",
    activityType: null,
    subtype: null,
    symbol: null,
    symbolName: null,
    isin: "IE000ZYRH0Q7",
    instrumentType: null,
    exchangeMic: null,
    quoteCcy: null,
    quoteMode: null,
    providerId: null,
    providerSymbol: null,
    quantity: "4.000",
    unitPrice: null,
    amount: "100.00",
    fee: null,
    tax: null,
    fxRate: null,
    currency: null,
    accountId: null,
    description: null,
    payee: null,
    comment: null,
    isExternal: null,
    sourceRecordId: null,
    ...overrides,
  };
}

const sentinelContext: StatementDraftContext = {
  parsedRows: [row],
  headers,
  fieldMappings: {
    date: "Fecha de la orden",
    isin: "ISIN",
    amount: "Importe estimado",
    quantity: "Nº de participaciones",
    activityType: FIXED_ACTIVITY_TYPE_PREFIX + "BUY",
    unitPrice: CALCULATED_UNIT_PRICE,
  },
  accountMappings: {},
  defaultCurrency: "EUR",
  defaultAccountId: "funds",
};

function draftsFor(activities: InterpretedActivity[]): ReturnType<typeof draftsFromStatement> {
  const statement: InterpretedStatement = { activities, diagnostics: [] };
  return draftsFromStatement(statement, sentinelContext);
}

describe("sentinel mappings applied to review drafts", () => {
  it("applies the fixed type, derives the price, and falls back to the ISIN symbol", () => {
    const [draft] = draftsFor([interpreted({})]);
    expect(draft).toMatchObject({
      activityType: "BUY",
      amount: "100.00",
      quantity: "4.000",
      unitPrice: "25.000000000000",
      currency: "EUR",
      currencySource: "default",
      status: "valid",
    });
    expect(draft.symbol).toBe("IE000ZYRH0Q7");
    expect(validateDraft(draft).status).toBe("valid");
  });

  it("lets the type in the file lose to the fixed choice", () => {
    const [draft] = draftsFor([interpreted({ activityType: "SELL" })]);
    expect(draft.activityType).toBe("BUY");
  });

  it("does not replace a supplied price with the derived one", () => {
    const [draft] = draftsFor([interpreted({ unitPrice: "26.50" })]);
    expect(draft.unitPrice).toBe("26.50");
  });
});
