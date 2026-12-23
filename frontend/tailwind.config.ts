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
        primary: "#000000",
        "primary-hover": "#262626",
        crypto: {
          long: "#00c076",
          short: "#f6465d",
          neutral: "#707070",
        },
      },
    },
  },
  plugins: [],
};
export default config;
