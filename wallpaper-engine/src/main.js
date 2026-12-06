const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const { open } = window.__TAURI__.dialog;

const pickBtn = document.getElementById("pick-btn");
const applyBtn = document.getElementById("apply-btn");
const freezeBtn = document.getElementById("freeze-btn");
const removeBtn = document.getElementById("remove-btn");
const quitBtn = document.getElementById("quit-btn");

const fileNameEl = document.getElementById("file-name");
const previewVideo = document.getElementById("preview-video");
const previewPlaceholder = document.getElementById("preview-placeholder");
const statusBadge = document.getElementById("status-badge");

const volumeSlider = document.getElementById("volume-slider");
const volumeLabel = document.getElementById("volume-label");
const fitSelect = document.getElementById("fit-select");
const qualitySelect = document.getElementById("quality-select");
const pauseFullscreenCheck = document.getElementById("pause-fullscreen");
const pauseBatteryCheck = document.getElementById("pause-battery");

let selectedVideoSrc = "";
let isWallpaperActive = false;
let isFrozen = false;

function updateStatus(text, badgeClass) {
  if (!statusBadge) return;
  statusBadge.textContent = text;
  statusBadge.className = `badge ${badgeClass}`;
}

function loadVideoIntoPreview(filePath) {
  const assetUrl = convertFileSrc(filePath);
  selectedVideoSrc = assetUrl;

  const cleanName = filePath.split(/[\\/]/).pop() || filePath;
  if (fileNameEl) fileNameEl.textContent = cleanName;

  if (previewPlaceholder) previewPlaceholder.style.display = "none";
  if (previewVideo) {
    previewVideo.style.display = "block";
    previewVideo.src = assetUrl;
    previewVideo.play().catch(() => {});
  }

  if (applyBtn) applyBtn.disabled = false;
  return assetUrl;
}

function resetAllState(statusText = "Idle (Wallpaper Removed)") {
  isWallpaperActive = false;
  isFrozen = false;
  selectedVideoSrc = "";

  try {
    localStorage.clear();
    sessionStorage.clear();
  } catch (_) {}

  if (previewVideo) {
    previewVideo.pause();
    previewVideo.removeAttribute("src");
    previewVideo.load();
    previewVideo.style.display = "none";
  }
  if (previewPlaceholder) {
    previewPlaceholder.style.display = "flex";
  }
  if (fileNameEl) {
    fileNameEl.textContent = "No video selected";
  }

  if (applyBtn) applyBtn.disabled = true;
  if (freezeBtn) {
    freezeBtn.disabled = true;
    freezeBtn.textContent = "Pause (0% CPU)";
  }
  if (removeBtn) {
    removeBtn.disabled = true;
  }

  updateStatus(statusText, "badge-idle");
}

async function activateWallpaper() {
  if (!selectedVideoSrc) return;

  try {
    await invoke("apply_wallpaper", {
      src: selectedVideoSrc,
      volume: Number(volumeSlider?.value ?? 0),
      fit: fitSelect?.value ?? "cover",
      quality: qualitySelect?.value ?? "2160",
    });

    isWallpaperActive = true;
    isFrozen = false;

    if (freezeBtn) {
      freezeBtn.disabled = false;
      freezeBtn.textContent = "Pause (0% CPU)";
    }
    if (removeBtn) {
      removeBtn.disabled = false;
    }

    updateStatus("Active on Desktop", "badge-active");
  } catch (err) {
    console.error("Failed to apply wallpaper:", err);
    updateStatus("Error Applying", "badge-paused");
  }
}

// 1. Choose Video File
if (pickBtn) {
  pickBtn.addEventListener("click", async () => {
    const file = await open({
      multiple: false,
      filters: [
        {
          name: "Video Wallpapers",
          extensions: ["mp4", "webm", "mkv", "mov", "avi"],
        },
      ],
    });

    if (typeof file === "string" && file.length > 0) {
      loadVideoIntoPreview(file);
    }
  });
}

// 2. Set as Wallpaper
if (applyBtn) {
  applyBtn.addEventListener("click", activateWallpaper);
}

// 3. Manual Pause / Resume (0% CPU)
if (freezeBtn) {
  freezeBtn.addEventListener("click", async () => {
    if (!isWallpaperActive) return;
    const nextFrozen = !isFrozen;
    await invoke("set_manual_freeze", { frozen: nextFrozen });
  });
}

// 4. Remove Wallpaper (Unloads video & resets UI)
if (removeBtn) {
  removeBtn.addEventListener("click", async () => {
    await invoke("remove_wallpaper");
  });
}

// 5. Quit BGedit Completely
if (quitBtn) {
  quitBtn.addEventListener("click", async () => {
    await invoke("quit_bgedit");
  });
}

// 6. Live Volume, Fit & Protection Toggles
if (volumeSlider) {
  volumeSlider.addEventListener("input", async () => {
    const vol = Number(volumeSlider.value);
    if (volumeLabel) volumeLabel.textContent = `${vol}%`;
    if (isWallpaperActive) {
      await invoke("update_wallpaper_audio", { volume: vol });
    }
  });
}

if (fitSelect) {
  fitSelect.addEventListener("change", () => {
    if (isWallpaperActive) activateWallpaper();
  });
}

if (qualitySelect) {
  qualitySelect.addEventListener("change", () => {
    if (isWallpaperActive) activateWallpaper();
  });
}

async function syncProtectionFlags() {
  await invoke("set_protection_flags", {
    pauseFullscreen: Boolean(pauseFullscreenCheck?.checked ?? true),
    pauseBattery: Boolean(pauseBatteryCheck?.checked ?? true),
  });
}

if (pauseFullscreenCheck) {
  pauseFullscreenCheck.addEventListener("change", syncProtectionFlags);
}
if (pauseBatteryCheck) {
  pauseBatteryCheck.addEventListener("change", syncProtectionFlags);
}

// 7. Backend Event Listeners
listen("wallpaper:freeze", ({ payload }) => {
  // Ignore stale ticks once wallpaper has been removed or yielded
  if (!isWallpaperActive) return;

  isFrozen = Boolean(payload.frozen);
  if (freezeBtn) {
    freezeBtn.textContent = isFrozen ? "Resume Wallpaper" : "Pause (0% CPU)";
  }

  if (isFrozen) {
    updateStatus(`Paused (${payload.reason || "0% CPU"})`, "badge-paused");
  } else {
    updateStatus("Active on Desktop", "badge-active");
  }
});

listen("wallpaper:clear", () => {
  resetAllState("Idle (Cleared)");
});

// 8. Auto-Apply if launched via File Explorer right-click ("Open with BGedit")
(async () => {
  await syncProtectionFlags();
  const startupPath = await invoke("get_startup_file");
  if (startupPath) {
    loadVideoIntoPreview(startupPath);
    await activateWallpaper();
  }
})();