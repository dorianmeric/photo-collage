/// <reference types="vite/client" />

declare module "*.wasm?url" {
  const url: string;
  export default url;
}

interface ImportMetaEnv {
  /** Optional REST API URL shown in the editor footer. */
  readonly VITE_API_ENDPOINT?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
