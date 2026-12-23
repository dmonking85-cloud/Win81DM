const HOST_NAME = "com.win81dm.bridge";

const DEFAULT_SETTINGS = {
  autoCapture: true,
  excludedHosts: ["localhost", "127.0.0.1"],
};

const MEDIA_EXTENSIONS = [
  ".mp4", ".webm", ".mkv", ".mov", ".m4v", ".flv", ".avi",
  ".mp3", ".m4a", ".flac", ".ogg", ".opus", ".wav", ".aac",
  ".m3u8", ".mpd"
];

const MEDIA_CONTENT_TYPES = [
  "video/mp4", "video/webm", "video/x-matroska", "video/quicktime", "video/x-flv",
  "audio/mpeg", "audio/mp4", "audio/ogg", "audio/flac", "audio/wav", "audio/aac",
  "application/vnd.apple.mpegurl", "application/x-mpegurl", "application/dash+xml"
];

// Exclude DRM / license / key-exchange endpoints explicitly.
const DRM_PATTERNS = [
  "widevine", "playready", "fairplay", "license", "drm", "clearkey",
  "getlicense", "encryptionkey", "/key?", "cenc", "eme"
];

const VIDEO_PAGE_HOSTS = [
  "youtube.com", "youtu.be", "vimeo.com", "dailymotion.com", "twitch.tv",
  "soundcloud.com", "bandcamp.com", "peertube", "archive.org"
];

// Per-tab list of detected non-DRM media URLs (kept in memory; persisted lightly via badge)
const tabMedia = new Map();

function getSettings() {
  return new Promise((resolve) => {
    chrome.storage.local.get(DEFAULT_SETTINGS, (res) => resolve(res));
  });
}

function sendToNativeHost(payload) {
  return new Promise((resolve) => {
    try {
      chrome.runtime.sendNativeMessage(HOST_NAME, payload, (response) => {
        if (chrome.runtime.lastError) {
          resolve({ ok: false, message: chrome.runtime.lastError.message });
          return;
        }
        resolve(response || { ok: false, message: "Empty response from host" });
      });
    } catch (err) {
      resolve({ ok: false, message: String(err) });
    }
  });
}

function isHttpUrl(url) {
  return typeof url === "string" && (url.startsWith("http://") || url.startsWith("https://"));
}

function getHostname(url) {
  try {
    return new URL(url).hostname.toLowerCase();
  } catch {
    return "";
  }
}

function isExcluded(url, excludedHosts) {
  const host = getHostname(url);
  if (!host) return true;
  return excludedHosts.some((ex) => {
    const clean = ex.trim().toLowerCase();
    return clean && (host === clean || host.endsWith("." + clean));
  });
}

function looksLikeDrm(url) {
  const lower = url.toLowerCase();
  return DRM_PATTERNS.some((p) => lower.includes(p));
}

function isVideoPage(url) {
  const host = getHostname(url);
  return VIDEO_PAGE_HOSTS.some((h) => host === h || host.endsWith("." + h));
}

function updateBadge(tabId) {
  const list = tabMedia.get(tabId) || [];
  const count = list.length;
  chrome.action.setBadgeText({ tabId, text: count > 0 ? String(count) : "" });
  chrome.action.setBadgeBackgroundColor({ tabId, color: "#3898ff" });
}

// ── Context Menus ────────────────────────────────────────────────────────────
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "win81dm-download-link",
      title: "Download with Win81DM",
      contexts: ["link", "video", "audio", "image"],
    });
    chrome.contextMenus.create({
      id: "win81dm-grab-page",
      title: "Grab Non-DRM Video/Audio with Win81DM",
      contexts: ["page"],
    });
  });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "win81dm-download-link") {
    const targetUrl = info.linkUrl || info.srcUrl;
    if (!isHttpUrl(targetUrl)) return;
    await sendToNativeHost({
      type: "add_download",
      url: targetUrl,
      referer: info.pageUrl || (tab && tab.url) || undefined,
      user_agent: navigator.userAgent,
      start_now: true,
    });
  } else if (info.menuItemId === "win81dm-grab-page" && tab && isHttpUrl(tab.url)) {
    await sendToNativeHost({
      type: "grab_media",
      url: tab.url,
      title: tab.title || undefined,
      referer: tab.url,
    });
  }
});

// ── Auto-Capture Browser Downloads ───────────────────────────────────────────
chrome.downloads.onCreated.addListener(async (item) => {
  if (!isHttpUrl(item.finalUrl || item.url)) return;
  const dlUrl = item.finalUrl || item.url;
  const settings = await getSettings();
  if (!settings.autoCapture) return;
  if (isExcluded(dlUrl, settings.excludedHosts)) return;

  // Ping native host first so we only cancel Chrome's download if Win81DM is running.
  const ping = await sendToNativeHost({ type: "ping" });
  if (!ping || !ping.ok) return;

  const res = await sendToNativeHost({
    type: "add_download",
    url: dlUrl,
    file_name: item.filename || undefined,
    referer: item.referrer || undefined,
    user_agent: navigator.userAgent,
  });

  if (res && res.ok) {
    try {
      chrome.downloads.cancel(item.id, () => {
        chrome.downloads.erase({ id: item.id });
      });
    } catch {
      // Ignore if download already completed instantly
    }
  }
});

// ── Passive Non-DRM Media Detector ───────────────────────────────────────────
chrome.webRequest.onHeadersReceived.addListener(
  (details) => {
    if (details.tabId < 0) return;
    const url = details.url;
    if (!isHttpUrl(url) || looksLikeDrm(url)) return;

    const lowerPath = url.split("?")[0].toLowerCase();
    const extMatch = MEDIA_EXTENSIONS.some((ext) => lowerPath.endsWith(ext));

    let contentType = "";
    let contentLength = 0;
    for (const h of details.responseHeaders || []) {
      const name = h.name.toLowerCase();
      if (name === "content-type" && h.value) {
        contentType = h.value.split(";")[0].trim().toLowerCase();
      } else if (name === "content-length" && h.value) {
        contentLength = parseInt(h.value, 10) || 0;
      }
    }

    const mimeMatch = MEDIA_CONTENT_TYPES.includes(contentType);
    if (!extMatch && !mimeMatch) return;

    // Ignore tiny media fragments (< 64 KB) except playlist manifests
    const isManifest = lowerPath.endsWith(".m3u8") || lowerPath.endsWith(".mpd") || contentType.includes("mpegurl") || contentType.includes("dash+xml");
    if (!isManifest && contentLength > 0 && contentLength < 65536) return;

    const list = tabMedia.get(details.tabId) || [];
    if (list.some((m) => m.url === url)) return;
    if (list.length >= 25) list.shift();

    let name = "media";
    try {
      const segs = new URL(url).pathname.split("/").filter(Boolean);
      name = decodeURIComponent(segs[segs.length - 1] || contentType || "media");
    } catch {}

    list.push({
      url,
      name,
      contentType: contentType || (isManifest ? "playlist" : "media"),
      size: contentLength,
      isManifest,
    });
    tabMedia.set(details.tabId, list);
    updateBadge(details.tabId);
  },
  { urls: ["<all_urls>"] },
  ["responseHeaders"]
);

chrome.tabs.onRemoved.addListener((tabId) => {
  tabMedia.delete(tabId);
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.status === "loading") {
    tabMedia.delete(tabId);
    updateBadge(tabId);
  }
});

// ── Messages from Popup UI ───────────────────────────────────────────────────
chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg.action === "get_tab_state") {
    const tabId = msg.tabId;
    sendToNativeHost({ type: "ping" }).then((status) => {
      sendResponse({
        hostStatus: status,
        media: tabMedia.get(tabId) || [],
        isVideoPage: isVideoPage(msg.tabUrl || ""),
      });
    });
    return true;
  }
  if (msg.action === "send_request") {
    sendToNativeHost(msg.payload).then(sendResponse);
    return true;
  }
  if (msg.action === "get_settings") {
    getSettings().then(sendResponse);
    return true;
  }
  if (msg.action === "save_settings") {
    chrome.storage.local.set(msg.settings, () => sendResponse({ ok: true }));
    return true;
  }
  return false;
});
