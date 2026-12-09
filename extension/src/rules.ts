export type MediaCandidate = { url: string; type?: string; size?: number };
export type Rules = { minimumBytes: number; allowedExtensions: string[]; excludedHosts: string[] };

export const defaultRules: Rules = {
  minimumBytes: 1_048_576,
  allowedExtensions: [".mp4", ".m3u8", ".mpd", ".webm", ".mp3", ".m4a", ".m4v", ".m4s", ".ts"],
  excludedHosts: [],
};

export function sanitizeRules(value: unknown): Rules {
  if (typeof value !== "object" || value === null) return defaultRules;
  const stored = value as Partial<Rules>;
  return {
    minimumBytes: typeof stored.minimumBytes === "number" && Number.isFinite(stored.minimumBytes) ? Math.max(0, Math.min(1_073_741_824, stored.minimumBytes)) : defaultRules.minimumBytes,
    allowedExtensions: Array.isArray(stored.allowedExtensions) ? stored.allowedExtensions.filter((item): item is string => typeof item === "string" && /^\.[a-z0-9]{1,8}$/i.test(item)).slice(0, 32) : defaultRules.allowedExtensions,
    excludedHosts: Array.isArray(stored.excludedHosts) ? stored.excludedHosts.filter((item): item is string => typeof item === "string" && /^[a-z0-9.-]{1,253}$/i.test(item)).slice(0, 128) : defaultRules.excludedHosts,
  };
}

export function shouldInclude(candidate: MediaCandidate, pageUrl: string, rules: Rules, bypass = false): boolean {
  let media: URL;
  let page: URL;
  try { media = new URL(candidate.url); page = new URL(pageUrl); } catch { return false; }
  if (media.protocol !== "https:" && media.protocol !== "http:") return false;
  if (rules.excludedHosts.some((host) => host.toLowerCase() === page.hostname.toLowerCase())) return false;
  const extensionMatch = rules.allowedExtensions.some((extension) => media.pathname.toLowerCase().endsWith(extension));
  const typeMatch = /^(video|audio)\//i.test(candidate.type ?? "") || /mpegurl|dash\+xml/i.test(candidate.type ?? "");
  if (!extensionMatch && !typeMatch) return false;
  return bypass || typeMatch && /mpegurl|dash\+xml/i.test(candidate.type ?? "") || candidate.size === undefined || candidate.size >= rules.minimumBytes;
}

export function normalizeCandidates(candidates: MediaCandidate[], pageUrl: string, rules = defaultRules, bypass = false): MediaCandidate[] {
  const seen = new Set<string>();
  return candidates.filter((candidate) => {
    if (!shouldInclude(candidate, pageUrl, rules, bypass)) return false;
    const key = candidate.url;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}
