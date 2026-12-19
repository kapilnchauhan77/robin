// Excalidraw loads its fonts from here. Without it, it falls back to a public CDN (blocked by the page's CSP).
window.EXCALIDRAW_ASSET_PATH = new URL('.', location.href).href;
