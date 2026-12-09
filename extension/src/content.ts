import { normalizeCandidates, type MediaCandidate } from "./rules";
import browser from "webextension-polyfill";

const HOST_ID = "cdm-media-control";
const MEDIA_SELECTOR = "video,audio,source";
function findCandidates(): MediaCandidate[] {
  const found: MediaCandidate[] = [];
  for (const element of document.querySelectorAll<HTMLMediaElement | HTMLSourceElement>(MEDIA_SELECTOR)) {
    const url = element instanceof HTMLSourceElement ? element.src : element.currentSrc || element.src;
    if (!url) continue;
    found.push({ url, type: element.getAttribute("type") ?? undefined });
  }
  for (const entry of performance.getEntriesByType("resource")) {
    const resource = entry as PerformanceResourceTiming;
    if (/\.(mp4|m3u8|mpd|webm|mp3|m4a|m4v|m4s|ts)(?:$|\?)/i.test(resource.name)) {
      found.push({ url: resource.name, size: resource.transferSize || undefined });
    }
  }
  return normalizeCandidates(found, location.href);
}

function mount(): void {
  if (document.getElementById(HOST_ID)) return;
  const host = document.createElement("div");
  host.id = HOST_ID;
  host.style.cssText = "all:initial;position:fixed;z-index:2147483647;right:16px;bottom:16px";
  const shadow = host.attachShadow({ mode: "closed" });
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Send media to Cdm";
  button.setAttribute("aria-label", "Send detected media to Cdm Download Manager");
  button.style.cssText = "all:initial;display:block;padding:10px 14px;border:0;border-radius:20px;background:#174ea6;color:#fff;font:600 14px system-ui;cursor:pointer;box-shadow:0 2px 8px #0005";
  button.addEventListener("click", async (event) => {
    if (!event.isTrusted) return;
    button.disabled = true;
    button.textContent = "Opening Cdm…";
    try {
      const candidates = findCandidates();
      const first = candidates[0];
      if (first) await browser.runtime.sendMessage({ type: "ADD_MEDIA", candidate: first, pageUrl: location.href, title: document.title, bypass: event.shiftKey });
      else button.textContent = "No media found";
    } catch { button.textContent = "Open Cdm extension"; }
    finally { window.setTimeout(() => { button.disabled = false; button.textContent = "Send media to Cdm"; }, 2200); }
  });
  shadow.append(button);
  document.documentElement.append(host);
}

const isolatedGlobal = globalThis as typeof globalThis & { __cdmContentInstalled?: boolean };
if (!isolatedGlobal.__cdmContentInstalled) {
  isolatedGlobal.__cdmContentInstalled = true;
  if (document.documentElement) mount();
  browser.runtime.onMessage.addListener((message: unknown) => {
    if (typeof message === "object" && message !== null && "type" in message && message.type === "SCAN_MEDIA") {
      return Promise.resolve({ candidates: findCandidates(), pageUrl: location.href, title: document.title });
    }
  });
}
