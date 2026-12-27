import { Icons } from "@wealthfolio/ui/components/ui/icons";

export const INVERSIS_MATCH_STATES = {
  unmatched: {
    card: "border-s-destructive",
    badge:
      "border-destructive-subtle-border bg-destructive-subtle text-destructive-subtle-foreground",
    icon: Icons.AlertCircle,
  },
  matched: {
    card: "border-s-success",
    badge: "border-success-subtle-border bg-success-subtle text-success-subtle-foreground",
    icon: Icons.CheckCircle,
  },
};
