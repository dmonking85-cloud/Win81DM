function fmtSize(bytes) {
  if (!bytes || bytes <= 0) return "";
  if (bytes >= 1048576) return (bytes / 1048576).toFixed(1) + " MB";
  return (bytes / 1024).toFixed(0) + " KB";
}

function setStatus(text, isErr) {
  const el = document.getElementById("status-msg");
  el.textContent = text;
  el.style.color = isErr ? "#eb5757" : "#40c980";
}

let activeTab = null;

function init() {
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    activeTab = tabs[0] || null;
    if (!activeTab) return;

    chrome.runtime.sendMessage({ action: "get_settings" }, (settings) => {
      document.getElementById("auto-capture").checked = Boolean(settings.autoCapture);
      document.getElementById("excluded-hosts").value = (settings.excludedHosts || []).join(", ");
    });

    chrome.runtime.sendMessage(
      { action: "get_tab_state", tabId: activeTab.id, tabUrl: activeTab.url || "" },
      (state) => {
        const badge = document.getElementById("host-badge");
        if (state && state.hostStatus && state.hostStatus.ok) {
          badge.textContent = "Connected";
          badge.className = "badge online";
        } else {
          badge.textContent = "Offline";
          badge.className = "badge offline";
          if (state && state.hostStatus && state.hostStatus.message) {
            setStatus(state.hostStatus.message, true);
          }
        }
        renderMedia(state ? state.media : []);
      }
    );
  });

  document.getElementById("auto-capture").addEventListener("change", (e) => {
    chrome.runtime.sendMessage({
      action: "save_settings",
      settings: { autoCapture: e.target.checked },
    });
  });

  document.getElementById("save-hosts-btn").addEventListener("click", () => {
    const raw = document.getElementById("excluded-hosts").value;
    const hosts = raw.split(",").map((s) => s.trim()).filter(Boolean);
    chrome.runtime.sendMessage(
      { action: "save_settings", settings: { excludedHosts: hosts } },
      () => setStatus("Exclusions saved.", false)
    );
  });

  document.getElementById("grab-page-btn").addEventListener("click", () => {
    if (!activeTab || !activeTab.url) return;
    chrome.runtime.sendMessage(
      {
        action: "send_request",
        payload: {
          type: "grab_media",
          url: activeTab.url,
          title: activeTab.title || undefined,
          referer: activeTab.url,
        },
      },
      (resp) => {
        if (resp && resp.ok) {
          setStatus("Sent page to Win81DM Media Grabber.", false);
        } else {
          setStatus((resp && resp.message) || "Win81DM is not running.", true);
        }
      }
    );
  });
}

function renderMedia(items) {
  const container = document.getElementById("media-list");
  if (!items || items.length === 0) {
    container.innerHTML = '<div class="empty">No non-DRM media detected on this tab yet.</div>';
    return;
  }
  container.innerHTML = "";
  for (const item of items) {
    const row = document.createElement("div");
    row.className = "media-item";

    const meta = document.createElement("div");
    meta.className = "media-meta";
    const name = document.createElement("div");
    name.className = "media-name";
    name.textContent = item.name;
    name.title = item.url;
    const sub = document.createElement("div");
    sub.className = "media-sub";
    sub.textContent = [item.contentType, fmtSize(item.size)].filter(Boolean).join(" • ");
    meta.appendChild(name);
    meta.appendChild(sub);

    const btn = document.createElement("button");
    btn.className = "dl-btn";
    btn.textContent = item.isManifest ? "Grab" : "Download";
    btn.addEventListener("click", () => {
      const payload = item.isManifest
        ? { type: "grab_media", url: item.url, title: item.name, referer: activeTab ? activeTab.url : undefined }
        : { type: "add_download", url: item.url, file_name: item.name, referer: activeTab ? activeTab.url : undefined };
      chrome.runtime.sendMessage({ action: "send_request", payload }, (resp) => {
        if (resp && resp.ok) {
          setStatus("Sent to Win81DM!", false);
        } else {
          setStatus((resp && resp.message) || "Win81DM offline.", true);
        }
      });
    });

    row.appendChild(meta);
    row.appendChild(btn);
    container.appendChild(row);
  }
}

document.addEventListener("DOMContentLoaded", init);
