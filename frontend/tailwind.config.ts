import type { Config } from "tailwindcss";

const config: Config = {
  darkMode: "class",
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        background: "var(--bg-canvas)",
        surface: "var(--bg-surface)",
        "surface-subtle": "var(--bg-subtle)",
        "surface-border": "var(--border-subtle)",
        "surface-hover": "var(--bg-hover)",
        crypto: {
          long: "#00c076",
          short: "#f6465d",
        },
      },
    },
  },
  plugins: [],
};
export default config;
