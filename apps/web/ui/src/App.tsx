import { useEffect, useState } from "react";

import { CollageEditor, type Engine } from "@photo-collage/ui";
import { createWasmEngine } from "./engine";
import "./app.css";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * The Vite shell: load the WASM engine, then hand it to the reusable editor.
 *
 * Nothing here is collage-specific — swapping `createWasmEngine` for an API-backed engine would
 * keep this component and `packages/ui` unchanged.
 */
export function App() {
  const [engine, setEngine] = useState<Engine | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    createWasmEngine()
      .then((loaded) => {
        if (cancelled) return;
        // Development hook: lets the UI smoke test (and the browser console) drive the engine
        // directly. Never exposed in a production build, because Vite inlines DEV as false.
        if (import.meta.env.DEV) {
          (window as unknown as { __photoCollage?: Engine }).__photoCollage = loaded;
        }
        setEngine(loaded);
      })
      .catch((problem) => {
        if (!cancelled) setError(errorMessage(problem));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (error) {
    return (
      <div className="pc-shell-message pc-shell-error">
        <h1>The collage engine could not start</h1>
        <p>{error}</p>
        <p>
          This build needs WebAssembly and a browser from the last few years. Reload the page to
          try again.
        </p>
      </div>
    );
  }

  if (!engine) {
    return (
      <div className="pc-shell-message">
        <h1>PhotoCollage</h1>
        <p>Loading the collage engine…</p>
      </div>
    );
  }

  const apiEndpoint = import.meta.env.VITE_API_ENDPOINT as string | undefined;
  return <CollageEditor engine={engine} apiEndpoint={apiEndpoint} />;
}
