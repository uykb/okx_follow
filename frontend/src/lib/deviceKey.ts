import {
  deleteNativeDeviceKey,
  getNativeDevicePublicKey,
  isNativeApp,
  signNativeDeviceChallenge,
} from "@/lib/native";

export const CHALLENGE_MESSAGE_PREFIX = "coinsent-auth-v1:";

const IDB_NAME = "okx_sentinel_device_keys";
const IDB_STORE = "keys";
const IDB_KEY = "primary";

export function bytesToBase64Url(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

export function base64UrlToBytes(b64url: string): Uint8Array {
  const normalized = b64url.trim().replace(/-/g, "+").replace(/_/g, "/");
  const padLen = (4 - (normalized.length % 4)) % 4;
  const padded = normalized + "=".repeat(padLen);
  const binary = atob(padded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

interface StoredWebKeyPair {
  publicKeyB64: string;
  privateKey: CryptoKey;
}

function openKeyDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(IDB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(IDB_STORE)) {
        db.createObjectStore(IDB_STORE);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error || new Error("Failed opening IndexedDB"));
  });
}

async function readWebKeyPair(): Promise<StoredWebKeyPair | null> {
  const db = await openKeyDb();
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, "readonly");
      const req = tx.objectStore(IDB_STORE).get(IDB_KEY);
      req.onsuccess = () => resolve((req.result as StoredWebKeyPair | undefined) ?? null);
      req.onerror = () => reject(req.error || new Error("Failed reading device key"));
    });
  } finally {
    db.close();
  }
}

async function writeWebKeyPair(record: StoredWebKeyPair): Promise<void> {
  const db = await openKeyDb();
  try {
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, "readwrite");
      const req = tx.objectStore(IDB_STORE).put(record, IDB_KEY);
      req.onsuccess = () => resolve();
      req.onerror = () => reject(req.error || new Error("Failed saving device key"));
    });
  } finally {
    db.close();
  }
}

async function deleteWebKeyPair(): Promise<void> {
  if (typeof indexedDB === "undefined") return;
  const db = await openKeyDb();
  try {
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, "readwrite");
      const req = tx.objectStore(IDB_STORE).delete(IDB_KEY);
      req.onsuccess = () => resolve();
      req.onerror = () => reject(req.error || new Error("Failed deleting device key"));
    });
  } finally {
    db.close();
  }
}

async function getOrCreateWebKeyPair(): Promise<StoredWebKeyPair> {
  const existing = await readWebKeyPair();
  if (existing?.publicKeyB64 && existing?.privateKey) {
    return existing;
  }
  const keyPair = await crypto.subtle.generateKey(
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["sign", "verify"]
  );
  const rawPub = new Uint8Array(await crypto.subtle.exportKey("raw", keyPair.publicKey));
  const record: StoredWebKeyPair = {
    publicKeyB64: bytesToBase64Url(rawPub),
    privateKey: keyPair.privateKey,
  };
  await writeWebKeyPair(record);
  return record;
}

export async function getOrCreateDevicePublicKey(): Promise<string> {
  if (isNativeApp()) {
    return await getNativeDevicePublicKey();
  }
  const kp = await getOrCreateWebKeyPair();
  return kp.publicKeyB64;
}

export async function signDeviceChallenge(
  challenge: string
): Promise<{ publicKey: string; signature: string }> {
  const trimmed = challenge.trim();
  if (!trimmed) {
    throw new Error("challenge is required");
  }
  if (isNativeApp()) {
    return await signNativeDeviceChallenge(trimmed);
  }
  const kp = await getOrCreateWebKeyPair();
  const payload = new TextEncoder().encode(`${CHALLENGE_MESSAGE_PREFIX}${trimmed}`);
  const sigBuf = await crypto.subtle.sign(
    { name: "ECDSA", hash: "SHA-256" },
    kp.privateKey,
    payload
  );
  return {
    publicKey: kp.publicKeyB64,
    signature: bytesToBase64Url(new Uint8Array(sigBuf)),
  };
}

export async function deleteDeviceKey(): Promise<void> {
  if (isNativeApp()) {
    await deleteNativeDeviceKey();
    return;
  }
  await deleteWebKeyPair();
}
