import { createContext, useContext, useEffect, useState } from "react";
import { Preferences } from "@capacitor/preferences";
import { isNativeApp, syncNativeStatusBar } from "@/lib/native";

export type ThemeMode = "light" | "dark";

const THEME_KEY = "okx_theme";

interface ThemeContextValue {
  theme: ThemeMode;
  toggleTheme: () => void;
  setTheme: (theme: ThemeMode) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

function getInitialTheme(): ThemeMode {
  try {
    const saved = localStorage.getItem(THEME_KEY);
    if (saved === "dark" || saved === "light") return saved;
    if (window.matchMedia?.("(prefers-color-scheme: dark)").matches) return "dark";
  } catch {
    // ignore storage errors
  }
  return "light";
}

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const [theme, setTheme] = useState<ThemeMode>(getInitialTheme);

  // Hydrate from Capacitor Preferences in case WebView localStorage was cleared
  useEffect(() => {
    if (!isNativeApp()) return;
    let cancelled = false;
    void Preferences.get({ key: THEME_KEY })
      .then(({ value }) => {
        if (!cancelled && (value === "dark" || value === "light")) {
          setTheme((prev) => (prev === value ? prev : value));
        }
      })
      .catch(() => {
        // ignore storage errors
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("dark", theme === "dark");
    const meta = document.getElementById("meta-theme-color");
    if (meta) {
      meta.setAttribute("content", theme === "dark" ? "#0b0e11" : "#f7f8fa");
    }
    void syncNativeStatusBar(theme);
    try {
      localStorage.setItem(THEME_KEY, theme);
    } catch {
      // ignore storage errors
    }
    if (isNativeApp()) {
      void Preferences.set({ key: THEME_KEY, value: theme }).catch(() => {
        // ignore storage errors
      });
    }
  }, [theme]);

  const toggleTheme = () => setTheme((prev) => (prev === "dark" ? "light" : "dark"));

  return (
    <ThemeContext.Provider value={{ theme, toggleTheme, setTheme }}>
      {children}
    </ThemeContext.Provider>
  );
}

export function useTheme() {
  const ctx = useContext(ThemeContext);
  if (!ctx) throw new Error("useTheme must be used within ThemeProvider");
  return ctx;
}
