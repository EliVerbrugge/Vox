// Save games in a folder on disk, through the File System Access API.
//
// The player picks the folder the first time; its handle is kept in IndexedDB so later
// sessions write there directly (the browser may ask once per session to allow it again).

const DB = "voxel-siege";
const STORE = "handles";
const KEY = "save-folder";

function idb() {
  return new Promise((resolve, reject) => {
    const open = indexedDB.open(DB, 1);
    open.onupgradeneeded = () => open.result.createObjectStore(STORE);
    open.onsuccess = () => resolve(open.result);
    open.onerror = () => reject(open.error);
  });
}

async function idbGet(key) {
  const db = await idb();
  return new Promise((resolve, reject) => {
    const req = db.transaction(STORE).objectStore(STORE).get(key);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

async function idbSet(key, value) {
  const db = await idb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE, "readwrite");
    tx.objectStore(STORE).put(value, key);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export function savesSupported() {
  return typeof window.showDirectoryPicker === "function";
}

// The folder picked before, if any (without asking for anything).
async function remembered() {
  try {
    return (await idbGet(KEY)) || null;
  } catch {
    return null;
  }
}

// The name of the save folder, or "" if none has been picked yet.
export async function savesFolderName() {
  const dir = await remembered();
  return dir ? dir.name : "";
}

// Ask the player for a folder (and remember it). Needs a click to have just happened.
export async function savesPickFolder() {
  const dir = await window.showDirectoryPicker({ id: "voxel-siege-saves", mode: "readwrite", startIn: "documents" });
  await idbSet(KEY, dir);
  return dir.name;
}

// The save folder with write access: the remembered one (asking to allow it again if the
// browser forgot), or a newly picked one the first time.
async function folder(pickIfNone) {
  let dir = await remembered();
  if (!dir) {
    if (!pickIfNone) return null;
    await savesPickFolder();
    dir = await remembered();
  }
  const opts = { mode: "readwrite" };
  if ((await dir.queryPermission(opts)) !== "granted" && (await dir.requestPermission(opts)) !== "granted") {
    throw new Error("no permission to use the folder " + dir.name);
  }
  return dir;
}

// Write `text` to `name` in the save folder. Returns the folder's name.
export async function savesWrite(name, text) {
  const dir = await folder(true);
  const file = await dir.getFileHandle(name, { create: true });
  const out = await file.createWritable();
  await out.write(text);
  await out.close();
  return dir.name;
}

// The save files in the folder, newest first: [{ name, modified (ms), size }].
export async function savesList() {
  const dir = await folder(false);
  if (!dir) return [];
  const list = [];
  for await (const entry of dir.values()) {
    if (entry.kind === "file" && entry.name.toLowerCase().endsWith(".json")) {
      const f = await entry.getFile();
      list.push({ name: entry.name, modified: f.lastModified, size: f.size });
    }
  }
  list.sort((a, b) => b.modified - a.modified);
  return list;
}

export async function savesRead(name) {
  const dir = await folder(false);
  if (!dir) throw new Error("no save folder picked");
  return (await (await dir.getFileHandle(name)).getFile()).text();
}

export async function savesDelete(name) {
  const dir = await folder(false);
  if (dir) await dir.removeEntry(name);
}
