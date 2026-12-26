/// <reference types="vite/client" />
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { hydrateNativeStorage, isNativeApp } from "@/lib/native";
import { hydrateQueryCache } from "@/lib/queryCache";
import { queryClient } from "@/lib/queryClient";
import "./index.css";

async function bootstrap() {
  await hydrateNativeStorage();
  await hydrateQueryCache(queryClient);
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>
  );
}

void bootstrap();

if (import.meta.env.PROD && !isNativeApp() && "serviceWorker" in navigator) {
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("/sw.js").catch(() => {
      // Ignore SW registration error on non-HTTPS origins
    });
  });
}
