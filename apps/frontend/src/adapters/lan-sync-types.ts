export interface LanPeer {
  deviceId: string;
}

export interface LanSyncStatus {
  role: "host" | "client" | null;
  listening: boolean;
  address: string | null;
  paired: boolean;
  ready: boolean;
  lastSyncAt: string | null;
  error: string | null;
  /** Devices paired with this hub; empty for clients. */
  peers: LanPeer[];
  /** How many devices a hub can pair; gates the add-device flow. */
  maxPeers: number;
}
