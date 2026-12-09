import { defaultRules, normalizeCandidates, sanitizeRules, type MediaCandidate } from "./rules";
import browser from "webextension-polyfill";

type AddMessage = { type: "ADD_MEDIA"; candidate: MediaCandidate; pageUrl: string; title: string; bypass?: boolean; tabId?: number };
const hostName = "com.cdm.download_manager";
const acceptedTypes = new Set(["accept", "accept-language", "origin", "user-agent", "cookie", "referer"]);

function isUrl(value: unknown): value is string {
  if (typeof value !== "string" || value.length > 16_384) return false;
  try { const url = new URL(value); return (url.protocol === "https:" || url.protocol === "http:") && !url.username && !url.password; } catch { return false; }
}

function isAddMessage(value: unknown): value is AddMessage {
  if (typeof value !== "object" || value === null) return false;
  const item = value as Partial<AddMessage>;
  return item.type === "ADD_MEDIA" && typeof item.candidate === "object" && item.candidate !== null &&
    isUrl(item.candidate.url) && typeof item.pageUrl === "string" && isUrl(item.pageUrl) &&
    (item.candidate.type === undefined || typeof item.candidate.type === "string" && item.candidate.type.length <= 128 && !/[\r\n\0]/.test(item.candidate.type)) &&
    (item.candidate.size === undefined || typeof item.candidate.size === "number" && Number.isFinite(item.candidate.size) && item.candidate.size >= 0) &&
    (item.title === undefined || typeof item.title === "string" && item.title.length <= 512 && !item.title.includes("\0")) &&
    (item.bypass === undefined || typeof item.bypass === "boolean") &&
    (item.tabId === undefined || typeof item.tabId === "number" && Number.isInteger(item.tabId));
}

async function getRules(): Promise<typeof defaultRules> {
  const { rules } = await browser.storage.local.get("rules");
  return sanitizeRules(rules);
}

async function captureHeaders(tabId: number, mediaUrl: string): Promise<{ headers: { name: string; value: string }[]; cookie?: string; referer?: string }> {
  const key = `headers:${tabId}:${mediaUrl}`;
  const stored = await browser.storage.session.get(key);
  const entry = stored[key] as { at?: number; headers?: unknown } | undefined;
  await browser.storage.session.remove(key);
  if (!entry || typeof entry.at !== "number" || Date.now() - entry.at > 120_000) return { headers: [] };
  const captured = entry.headers;
  if (!Array.isArray(captured)) return { headers: [] };
  const headers: { name: string; value: string }[] = [];
  let cookie: string | undefined;
  let referer: string | undefined;
  for (const header of captured) {
    if (typeof header?.name !== "string" || typeof header?.value !== "string") continue;
    if (header.name.toLowerCase() === "cookie") cookie = header.value.slice(0, 8192);
    else if (header.name.toLowerCase() === "referer") referer = header.value.slice(0, 16_384);
    else if (acceptedTypes.has(header.name.toLowerCase()) && header.value.length <= 4096) headers.push(header);
  }
  return { headers: headers.slice(0, 32), cookie, referer };
}

async function sendToDesktop(message: AddMessage, tabId: number): Promise<string> {
  const rules = await getRules();
  if (!normalizeCandidates([message.candidate], message.pageUrl, rules, message.bypass)[0]) return "Filtered by your media rules";
  const request = {
    version: 1, action: "add", url: message.candidate.url, page_url: message.pageUrl,
    title: message.title.slice(0, 512), media_type: (message.candidate.type ?? "").slice(0, 128),
    ...(await captureHeaders(tabId, message.candidate.url)),
  };
  try {
    const response = await browser.runtime.sendNativeMessage(hostName, request) as { ok?: boolean; code?: string };
    return response?.ok ? "Cdm opened the download for review" : response?.code === "desktop_not_running" ? "Start Cdm desktop first" : "Cdm could not accept this request";
  } catch { return "Native host unavailable. Check the browser integration setup."; }
}

browser.runtime.onInstalled.addListener(() => {
  void browser.contextMenus.removeAll().then(() => {
    browser.contextMenus.create({ id: "cdm-page", title: "Send page media to Cdm", contexts: ["page"] });
    browser.contextMenus.create({ id: "cdm-link", title: "Send link to Cdm", contexts: ["link"] });
    browser.contextMenus.create({ id: "cdm-media", title: "Send media to Cdm", contexts: ["video", "audio"] });
  });
});

browser.contextMenus.onClicked.addListener((info, tab) => {
  if (!tab?.id || !isUrl(info.pageUrl)) return;
  const url = info.linkUrl ?? info.srcUrl;
  if (!isUrl(url)) return;
  const modifiers = (info as typeof info & { modifiers?: string[] }).modifiers;
  const item: AddMessage = { type: "ADD_MEDIA", candidate: { url }, pageUrl: info.pageUrl, title: tab.title ?? "", bypass: modifiers?.includes("Shift") };
  void sendToDesktop(item, tab.id);
});

browser.webRequest.onBeforeSendHeaders.addListener((details) => {
  if (details.tabId < 0 || !details.requestHeaders || !/\.(mp4|m3u8|mpd|webm|mp3|m4a|m4v|m4s|ts)(?:$|[?#])/i.test(details.url)) return;
  const headers = details.requestHeaders.filter((header) => header.name && acceptedTypes.has(header.name.toLowerCase()) && typeof header.value === "string");
  if (!headers.length) return;
  const key = `headers:${details.tabId}:${details.url}`;
  void browser.storage.session.set({ [key]: { at: Date.now(), headers: headers.slice(0, 32).map(({ name, value }) => ({ name, value: value?.slice(0, 8192) ?? "" })) } });
  return {};
}, { urls: ["http://*/*", "https://*/*"] }, ["requestHeaders", "extraHeaders"]);

browser.runtime.onMessage.addListener((raw: unknown, sender: browser.Runtime.MessageSender) => {
  if (typeof raw === "object" && raw !== null && "type" in raw && raw.type === "SCAN_ACTIVE_TAB") {
    const tabId = sender.tab?.id ?? Number((raw as { tabId?: unknown }).tabId);
    if (!Number.isInteger(tabId)) return Promise.resolve({ error: "No active tab" });
    return browser.scripting.executeScript({ target: { tabId }, files: ["dist/content.js"] })
      .then(() => browser.tabs.sendMessage(tabId, { type: "SCAN_MEDIA" }))
      .catch(() => ({ error: "This page cannot be scanned" }));
  }
  if (!isAddMessage(raw) || sender.id !== browser.runtime.id) return;
  const tabId = sender.tab?.id ?? raw.tabId;
  if (typeof tabId !== "number" || !Number.isInteger(tabId)) return;
  return browser.tabs.get(tabId).then((tab) => {
    if (!tab.url || new URL(tab.url).origin !== new URL(raw.pageUrl).origin) return "Page changed; scan again before sending media.";
    return sendToDesktop(raw, tabId);
  }).then((status) => ({ status: status ?? "Request was not sent." }))
    .catch(() => ({ status: "The active tab is no longer available." }));
});
