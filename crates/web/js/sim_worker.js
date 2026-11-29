// Start the simulation worker: a module worker that loads this same build (the page's
// wasm-bindgen JS and .wasm, as named in trunk's loader script) and runs `sim_worker_main`.

function buildUrls() {
  for (const s of document.querySelectorAll('script[type="module"]')) {
    const js = /from\s+['"]([^'"]+\.js)['"]/.exec(s.textContent);
    const wasm = /module_or_path:\s*['"]([^'"]+\.wasm)['"]/.exec(s.textContent);
    if (js && wasm) {
      return [new URL(js[1], location.href).href, new URL(wasm[1], location.href).href];
    }
  }
  return null;
}

// A new simulation worker, or null if this page can't start one.
export function spawnSimWorker() {
  if (typeof Worker !== "function") return null;
  const urls = buildUrls();
  if (!urls) return null;
  const [js, wasm] = urls;
  const src =
    `import init, { sim_worker_main } from ${JSON.stringify(js)};\n` +
    `await init({ module_or_path: ${JSON.stringify(wasm)} });\n` +
    `sim_worker_main();\n`;
  const url = URL.createObjectURL(new Blob([src], { type: "text/javascript" }));
  try {
    return new Worker(url, { type: "module", name: "simulation" });
  } catch (e) {
    console.warn("no simulation worker:", e);
    return null;
  }
}
