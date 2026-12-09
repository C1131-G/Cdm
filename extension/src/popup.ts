import { defaultRules, normalizeCandidates, sanitizeRules, type MediaCandidate } from "./rules";
import browser from "webextension-polyfill";

const status = document.querySelector<HTMLParagraphElement>("#status");
const list = document.querySelector<HTMLUListElement>("#media");
const headerPermission = document.querySelector<HTMLInputElement>("#headers");
const minimumInput = document.querySelector<HTMLInputElement>("#minimum");
const extensionsInput = document.querySelector<HTMLInputElement>("#extensions");
const excludedInput = document.querySelector<HTMLInputElement>("#excluded");

function setStatus(message: string): void { if (status) status.textContent = message; }

async function scan(): Promise<void> {
  const runtime = browser.runtime as unknown as { getBrowserInfo?: () => Promise<unknown> };
  if (runtime.getBrowserInfo) {
    const privacyPermissions = browser.permissions as unknown as {
      contains: (details: { data_collection_permissions: string[] }) => Promise<boolean>;
      request: (details: { data_collection_permissions: string[] }) => Promise<boolean>;
    };
    const collection = ["websiteActivity", "websiteContent"];
    const alreadyGranted = await privacyPermissions.contains({ data_collection_permissions: collection });
    if (!alreadyGranted && !(await privacyPermissions.request({ data_collection_permissions: collection }))) {
      setStatus("Page inspection permission was not granted.");
      return;
    }
  }
  if (list) list.replaceChildren();
  const [tab] = await browser.tabs.query({ active: true, currentWindow: true });
  if (!tab?.id || !tab.url) { setStatus("Open a normal web page to scan media."); return; }
  const result = await browser.runtime.sendMessage({ type: "SCAN_ACTIVE_TAB", tabId: tab.id }) as { candidates?: MediaCandidate[]; pageUrl?: string; title?: string; error?: string };
  if (result.error || !result.pageUrl) { setStatus(result.error ?? "Could not scan this page."); return; }
  const { rules } = await browser.storage.local.get("rules");
  const candidates = normalizeCandidates(result.candidates ?? [], result.pageUrl, sanitizeRules(rules));
  setStatus(candidates.length ? `${candidates.length} media item(s) found` : "No media matched your rules.");
  for (const candidate of candidates) {
    const li = document.createElement("li");
    const label = document.createElement("div");
    label.textContent = candidate.url;
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = "Send to Cdm";
    button.addEventListener("click", async () => {
      button.disabled = true;
      const [tab] = await browser.tabs.query({ active: true, currentWindow: true });
      const response = await browser.runtime.sendMessage({ type: "ADD_MEDIA", candidate, pageUrl: result.pageUrl, title: result.title ?? "", tabId: tab?.id }) as { status?: string };
      setStatus(response.status ?? "Request sent.");
      button.disabled = false;
    });
    li.append(label, button);
    list?.append(li);
  }
}

async function initHeaderCapture(): Promise<void> {
  if (!headerPermission) return;
  headerPermission.checked = await browser.permissions.contains({ origins: ["http://*/*", "https://*/*"] });
  headerPermission.addEventListener("change", async () => {
    if (headerPermission.checked) {
      const granted = await browser.permissions.request({ origins: ["http://*/*", "https://*/*"] });
      headerPermission.checked = granted;
      setStatus(granted ? "Header capture enabled for sites you visit." : "Browser permission was not granted.");
    } else {
      await browser.permissions.remove({ origins: ["http://*/*", "https://*/*"] });
      headerPermission.checked = false;
      setStatus("Header capture disabled.");
    }
  });
}

async function initRules(): Promise<void> {
  const stored = await browser.storage.local.get("rules");
  const rules = sanitizeRules(stored.rules);
  if (minimumInput) minimumInput.value = String(Math.round(rules.minimumBytes / 1_048_576));
  if (extensionsInput) extensionsInput.value = rules.allowedExtensions.join(", ");
  if (excludedInput) excludedInput.value = rules.excludedHosts.join(", ");
  document.querySelector<HTMLButtonElement>("#save-rules")?.addEventListener("click", async () => {
    const parsedExtensions = (extensionsInput?.value ?? "").split(",").map((item) => item.trim().toLowerCase()).filter(Boolean);
    const parsedExcluded = (excludedInput?.value ?? "").split(",").map((item) => item.trim().toLowerCase()).filter(Boolean);
    const rules = sanitizeRules({
      minimumBytes: Number(minimumInput?.value ?? 1) * 1_048_576,
      allowedExtensions: parsedExtensions.length ? parsedExtensions : defaultRules.allowedExtensions,
      excludedHosts: parsedExcluded,
    });
    await browser.storage.local.set({ rules });
    setStatus("Media rules saved.");
  });
}

void initHeaderCapture();
void initRules();
document.querySelector<HTMLButtonElement>("#scan")?.addEventListener("click", () => void scan());
