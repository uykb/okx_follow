import type { CapacitorConfig } from "@capacitor/cli";

const config: CapacitorConfig = {
  appId: "com.uykb.okxsentinel",
  appName: "CoinSent",
  webDir: "dist",
  server: {
    androidScheme: "https",
  },
};

export default config;
