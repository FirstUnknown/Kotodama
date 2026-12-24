
/* ---------------- Визуальные темы оформления ---------------- */
function initThemes() {
  // Quiet Studio is the new default. Migrate once, then respect the user's choice.
  if (!localStorage.getItem("kotodama_quiet_migrated")) {
    localStorage.setItem("kotodama_theme", "quiet");
    localStorage.setItem("kotodama_quiet_migrated", "1");
  }
  const saved = localStorage.getItem("kotodama_theme") || "quiet";
  applyTheme(saved);
  const themeCards = $$("#themePicker .theme-card");
  themeCards.forEach((card) => {
    card.addEventListener("click", () => {
      const t = card.dataset.theme;
      applyTheme(t);
      const names = {
        quiet: "Quiet Studio",
        fox: "Obsidian Fox",
        sakura: "Sakura Blossom",
        shinjuku: "Neon Shinjuku",
        emerald: "Emerald Shrine"
      };
      setKitsuMsg("Тема оформления «" + (names[t] || t) + "» активирована! ✨");
    });
  });
  themeCards.forEach((card, index) => {
    card.addEventListener("keydown", (event) => {
      let next = null;
      if (event.key === "ArrowRight" || event.key === "ArrowDown") next = (index + 1) % themeCards.length;
      else if (event.key === "ArrowLeft" || event.key === "ArrowUp") next = (index - 1 + themeCards.length) % themeCards.length;
      else if (event.key === "Home") next = 0;
      else if (event.key === "End") next = themeCards.length - 1;
      if (next === null) return;
      event.preventDefault();
      themeCards[next].focus();
      themeCards[next].click();
    });
  });
}

function applyTheme(theme) {
  document.documentElement.setAttribute("data-theme", theme);
  localStorage.setItem("kotodama_theme", theme);
  $$("#themePicker .theme-card").forEach((c) => {
    const active = c.dataset.theme === theme;
    c.classList.toggle("active", active);
    c.setAttribute("aria-checked", active ? "true" : "false");
    c.tabIndex = active ? 0 : -1;
  });
}

/* ---------------- Стили и тональность перевода ---------------- */
function initStylePresets() {
  try {
    const raw = localStorage.getItem("kotodama_styles");
    S.styles = raw ? JSON.parse(raw) : [];
    if (!Array.isArray(S.styles)) S.styles = [];
  } catch (e) {
    S.styles = [];
  }

  function renderStyleTags() {
    const isNone = !S.styles || S.styles.length === 0;
    $$("#styleTags .style-tag").forEach((btn) => {
      const st = btn.dataset.style;
      if (st === "none") {
        btn.classList.toggle("active", isNone);
      } else {
        btn.classList.toggle("active", S.styles.includes(st));
      }
    });
  }

  renderStyleTags();

  $$("#styleTags .style-tag").forEach((btn) => {
    btn.addEventListener("click", () => {
      const st = btn.dataset.style;
      if (st === "none") {
        S.styles = [];
      } else {
        if (S.styles.includes(st)) {
          S.styles = S.styles.filter((x) => x !== st);
        } else {
          S.styles.push(st);
        }
      }
      localStorage.setItem("kotodama_styles", JSON.stringify(S.styles));
      renderStyleTags();
      const styleNames = {
        anime: "🌸 Аниме",
        rpg: "⚔️ RPG",
        scifi: "🤖 Sci-Fi",
        uncensored: "🔞 18+ Без цензуры"
      };
      if (S.styles.length === 0) {
        setKitsuMsg("Стиль перевода: точный нейтральный литературный ⚖️");
      } else {
        const labels = S.styles.map((s) => styleNames[s] || s).join(" + ");
        setKitsuMsg("Стиль перевода: " + labels + " ✨");
      }
    });
  });
}

"use strict";

/* ============================================================
   Русификатор игр — интерфейс. Связь с Python: window.pywebview.api
   ============================================================ */

const ICONS = {
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>',
  layers: '<path d="M12 3 2 8l10 5 10-5-10-5Z"/><path d="m2 16 10 5 10-5"/><path d="m2 12 10 5 10-5"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M4.9 4.9 7 7M17 17l2.1 2.1M2 12h3M19 12h3M4.9 19.1 7 17M17 7l2.1-2.1"/>',
  pen: '<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/>',
  edit: '<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/>',
  "file-text": '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6M8 13h8M8 17h6"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>',
  "folder-open": '<path d="M3 17V7a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v1"/><path d="M3 17l2.5-5.6A2 2 0 0 1 7.3 10H21l-2.7 7.8A2 2 0 0 1 16.4 19H5a2 2 0 0 1-2-2Z"/>',
  cpu: '<rect x="6" y="6" width="12" height="12" rx="2"/><rect x="9.5" y="9.5" width="5" height="5" rx=".6"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>',
  chip: '<path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9Z"/><path d="M19 15l.7 1.8 1.8.7-1.8.7L19 20l-.7-1.8-1.8-.7 1.8-.7Z"/><path d="M5 3.5l.5 1.3 1.3.5-1.3.5L5 7.1l-.5-1.3-1.3-.5 1.3-.5Z"/>',
  cloud: '<path d="M17.5 19a4.5 4.5 0 1 0-1.4-8.8A6 6 0 0 0 4.5 12 3.5 3.5 0 0 0 5 19Z"/>',
  download: '<path d="M12 3v12M7 10l5 5 5-5M4 21h16"/>',
  upload: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M17 8l-5-5-5 5M12 3v12"/>',
  monitor: '<rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4"/>',
  eye: '<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/>',
  refresh: '<path d="M21 12a9 9 0 1 1-2.6-6.4L21 8"/><path d="M21 3v5h-5"/>',
  zap: '<path d="M13 2 4 14h7l-1 8 9-12h-7Z"/>',
  undo: '<path d="M9 14 4 9l5-5"/><path d="M4 9h11a5 5 0 0 1 0 10h-3"/>',
  play: '<path d="m7 4 13 8-13 8Z"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
  link: '<path d="M10 14a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1"/><path d="M14 10a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1"/>',
  database: '<ellipse cx="12" cy="5" rx="8" ry="3"/><path d="M4 5v14c0 1.7 3.6 3 8 3s8-1.3 8-3V5"/><path d="M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14"/>',
  x: '<path d="M18 6 6 18M6 6l12 12"/>',
  check: '<path d="m5 12 5 5L20 7"/>',
  copy: '<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
  send: '<path d="m22 2-7 20-4-9-9-4Z"/><path d="M22 2 11 13"/>',
  alert: '<path d="M12 9v4M12 17h.01"/><path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 16v-4M12 8h.01"/>',
  "check-circle": '<circle cx="12" cy="12" r="9"/><path d="m8 12 3 3 5-6"/>',
  "x-circle": '<circle cx="12" cy="12" r="9"/><path d="m15 9-6 6M9 9l6 6"/>',
  pause: '<rect x="6" y="5" width="4" height="14" rx="1"/><rect x="14" y="5" width="4" height="14" rx="1"/>',
  star: '<path d="m12 3 2.7 5.6 6.1.9-4.4 4.3 1 6.1-5.4-2.9-5.4 2.9 1-6.1-4.4-4.3 6.1-.9Z"/>',
  gamepad: '<rect x="2" y="7" width="20" height="11" rx="5"/><path d="M7 11v3M5.5 12.5h3M15.5 12h.01M18 13.5h.01"/>',
  package: '<path d="M21 8 12 3 3 8v8l9 5 9-5Z"/><path d="m3 8 9 5 9-5M12 13v8"/><path d="m7.5 5.5 9 5"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  live: '<circle cx="12" cy="12" r="2"/><path d="M16.2 7.8a6 6 0 0 1 0 8.4M7.8 16.2a6 6 0 0 1 0-8.4M19.1 4.9a10 10 0 0 1 0 14.2M4.9 19.1a10 10 0 0 1 0-14.2"/>',
  power: '<path d="M12 3v9"/><path d="M6.3 7.3a8 8 0 1 0 11.4 0"/>',
  image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="m21 16-5-5L5 20"/>',
  "eye-off": '<path d="M3 3l18 18"/><path d="M10.6 5.1A10 10 0 0 1 12 5c6.5 0 10 7 10 7a17 17 0 0 1-3.2 4.1M6.6 6.6A17 17 0 0 0 2 12s3.5 7 10 7a9.7 9.7 0 0 0 5.4-1.6"/><path d="M9.9 9.9a3 3 0 0 0 4.2 4.2"/>',
  users: '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>',
  sparkles: '<path d="m12 3-1.9 5.8a2 2 0 0 1-1.3 1.3L3 12l5.8 1.9a2 2 0 0 1 1.3 1.3L12 21l1.9-5.8a2 2 0 0 1 1.3-1.3L21 12l-5.8-1.9a2 2 0 0 1-1.3-1.3Z"/><path d="M5 3v4"/><path d="M3 5h4"/><path d="M19 17v4"/><path d="M17 19h4"/>',
  font: '<path d="M4 7V4h16v3"/><path d="M9 20h6"/><path d="M12 4v16"/>',
};

const STAGES = [
  ["detect", "Движок"], ["prepare", "Подготовка"], ["extract", "Извлечение"],
  ["translator", "Переводчик"], ["translate", "Перевод"], ["inject", "Внедрение"], ["font", "Шрифт"],
];

const $ = (s, root = document) => root.querySelector(s);
const $$ = (s, root = document) => [...root.querySelectorAll(s)];
const api = () => window.pywebview.api;
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const icon = (name) => `<span class="i">${svg(name)}</span>`;
const svg = (name) => `<svg viewBox="0 0 24 24">${ICONS[name] || ""}</svg>`;
const gb = (bytes) => (bytes / 1e9).toFixed(1) + " ГБ";
const mb = (bytes) => Math.round(bytes / 1048576) + " МБ";
const size = (bytes) => (bytes >= 1e9 ? gb(bytes) : mb(bytes));

function paintIcons(root = document) {
  $$(".i[data-icon]", root).forEach((el) => { el.innerHTML = svg(el.dataset.icon); el.removeAttribute("data-icon"); });
}

const S = {
  init: null, game: null, mode: "machine", preset: null, provider: "deepseek",
  running: false, busy: false, hw: null, stage: null, downloads: {},
  lib: { games: [], status: "all", engine: "all", service: "all", search: "", loaded: false, scanning: false, scannedAt: 0, current: null },
  imp: null,
  liveTimer: null, liveSt: null, livePollToken: 0, liveRefreshing: false,
  liveSliderPending: {}, liveSliderSeq: 0,
};

const KITSU_TIPS = [
  "Архивариус Кицу на связи! Подскажу и помогу с переводом.",
  "Шрифты PT Sans решают проблему с квадратами □□□ в играх!",
  "Пакетная очередь позволяет перевести сразу несколько игр на ночь.",
  "В глоссарии можно зафиксировать имена персонажей, термины и артефакты.",
  "Режим «Нейросеть на ПК» работает полностью офлайн и сохраняет приватность.",
  "Для игр Unreal Engine и Game Pass отлично подходит «Живой перевод»!",
  "Кэш переводов помнит готовые фразы и не переводит их повторно.",
  "Создайте архив перевода Kotodama в один клик и отправьте другу!",
  "Оригинальные файлы игры сохраняются — всегда можно откатить перевод.",
  "Движок игры определяется автоматически при выборе папки с .exe!"
];

let kitsuAutoTimer = null;

function setKitsuMsg(msg, autoOpen = false) {
  const el = document.getElementById("kitsuBubble");
  if (el) {
    el.style.opacity = "0";
    el.style.transform = "translateY(3px)";
    setTimeout(() => {
      el.textContent = msg;
      el.title = msg;
      el.style.transition = "opacity 0.25s cubic-bezier(0.16, 1, 0.3, 1), transform 0.25s cubic-bezier(0.16, 1, 0.3, 1)";
      el.style.opacity = "1";
      el.style.transform = "translateY(0)";
    }, 140);
  }
  const card = document.getElementById("kitsuMascotCard");
  if (card) card.title = msg;

  const balloonText = document.getElementById("kitsuBalloonText");
  if (balloonText) balloonText.textContent = msg;

  const balloon = document.getElementById("kitsuBalloon");
  if (balloon && autoOpen) {
    balloon.classList.remove("hidden");
    if (kitsuAutoTimer) clearTimeout(kitsuAutoTimer);
    kitsuAutoTimer = setTimeout(() => {
      balloon.classList.add("hidden");
    }, 6000);
  }
}

function initKitsuTips() {
  const card = document.getElementById("kitsuMascotCard");
  const balloon = document.getElementById("kitsuBalloon");
  const balloonText = document.getElementById("kitsuBalloonText");
  const balloonClose = document.getElementById("kitsuBalloonClose");
  const balloonNext = document.getElementById("kitsuBalloonNext");
  if (!card) return;

  const showRandomTip = () => {
    const randomTip = KITSU_TIPS[Math.floor(Math.random() * KITSU_TIPS.length)];
    setKitsuMsg(randomTip);
    const av = card.querySelector(".kitsu-avatar");
    if (av) {
      av.style.transform = "scale(1.15) rotate(6deg)";
      setTimeout(() => { av.style.transform = ""; }, 300);
    }
  };

  card.addEventListener("click", (e) => {
    if (e.target.closest("#kitsuBalloon")) return;
    if (balloon) {
      const isClosed = balloon.classList.contains("hidden");
      if (isClosed) {
        if (kitsuAutoTimer) clearTimeout(kitsuAutoTimer);
        const curMsg = document.getElementById("kitsuBubble")?.textContent;
        if (curMsg && balloonText) balloonText.textContent = curMsg;
        balloon.classList.remove("hidden");
      } else {
        balloon.classList.add("hidden");
      }
    }
  });

  if (balloonClose) {
    balloonClose.addEventListener("click", (e) => {
      e.stopPropagation();
      if (kitsuAutoTimer) clearTimeout(kitsuAutoTimer);
      balloon.classList.add("hidden");
    });
  }

  if (balloonNext) {
    balloonNext.addEventListener("click", (e) => {
      e.stopPropagation();
      if (kitsuAutoTimer) clearTimeout(kitsuAutoTimer);
      showRandomTip();
    });
  }

  document.addEventListener("mousedown", (e) => {
    if (balloon && !balloon.classList.contains("hidden") && !e.target.closest("#kitsuMascotCard")) {
      balloon.classList.add("hidden");
    }
  });
}

/* ---------------- запуск ---------------- */

let bootStarted = false;

window.addEventListener("pywebviewready", () => { boot(); });
if (!window.pywebview) {
  setTimeout(() => {
    if (window.pywebview) return;
    const devMock = new URLSearchParams(window.location.search).get("mock") === "1";
    if (!devMock) {
      showBootError(new Error("Мост приложения (window.pywebview) недоступен. Запустите Kotodama через Kotodama.exe, а не открывайте index.html в браузере."));
      return;
    }
    console.warn("Kotodama: включён dev-mock API (?mock=1) — данные вымышленные.");
    window.pywebview = {
      api: {
        init: async () => ({ version: "4.5", settings: { mode: "local", local_gpu: true, cloud_provider: "deepseek" } }),
        hardware: async () => ({ ram_gb: 32, gpu_known: true, recommended: "qwen2.5-14b", gpus: [{ name: "NVIDIA GeForce RTX 4080", vram_gb: 16 }] }),
        overlay_status: async () => ({ running: false }),
        detect: async (path) => ({ ok: true, name: "Voreocracy", engine: "Ren'Py 8", path: "C:\\Games\\Voreocracy", russified: false }),
        library_list: async () => ({ ok: true, games: [] }),
        models_list: async () => ({ ok: true, installed: [], available: [] }),
        glossary_get: async () => ({ ok: true, entries: {} }),
        fonts_list: async () => ({ ok: true, fonts: [] }),
        queue_list: async () => ({ ok: true, queue: { items: [] } }),
        download_machine: async () => ({ ok: true }),
        urm_status: async () => ({ installed: false })
      }
    };
    boot();
  }, 200);
}

function hideBootError() {
  const box = document.getElementById("bootError");
  if (box) box.remove();
}

function showBootError(error) {
  const message = error && error.message ? error.message : String(error || "Неизвестная ошибка");
  let box = document.getElementById("bootError");
  if (!box) {
    box = document.createElement("div");
    box.id = "bootError";
    box.setAttribute("role", "alert");
    box.style.cssText = "position:fixed;inset:0;z-index:100000;display:flex;align-items:center;justify-content:center;padding:24px;background:rgba(6,8,14,.94);color:#e8ecf6;text-align:center;";
    const card = document.createElement("div");
    card.style.cssText = "max-width:560px;padding:28px 32px;border:1px solid rgba(255,255,255,.12);border-radius:16px;background:#0d111b;font-family:inherit;";
    const title = document.createElement("h2");
    title.textContent = "Kotodama не удалось запуститься";
    title.style.cssText = "margin:0 0 10px;font-size:20px;";
    const text = document.createElement("p");
    text.id = "bootErrorText";
    text.style.cssText = "margin:0 0 18px;color:#aab3c5;line-height:1.5;white-space:pre-wrap;";
    const retry = document.createElement("button");
    retry.type = "button";
    retry.className = "btn primary";
    retry.textContent = "Перезапустить";
    retry.addEventListener("click", () => { window.location.reload(); });
    card.appendChild(title);
    card.appendChild(text);
    card.appendChild(retry);
    box.appendChild(card);
    document.body.appendChild(box);
  }
  box.style.display = "flex";
  const textEl = document.getElementById("bootErrorText");
  if (textEl) textEl.textContent = "Ошибка: " + message + "\nЕсли проблема повторяется, перезапустите Kotodama.";
}

async function boot() {
  if (bootStarted) return;
  bootStarted = true;
  hideBootError();
  try {
    paintIcons();
    // Canonical button markup is cached before the first save and reused to
    // restore a button after a superseded request; capture it after icons exist.
    if ($("#untranslatedSave")) untranslatedSaveButtonHtml = $("#untranslatedSave").innerHTML;
    if ($("#charactersSave")) charactersSaveButtonHtml = $("#charactersSave").innerHTML;
    initKitsuTips();
    initThemes();
    initStylePresets();
    S.init = await api().init();
    if (!S.init) throw new Error("Приложение не вернуло начальные настройки");
    setKitsuMsg("Архивариус Кицу готова! Выберите игру для локализации.");
    const st = S.init.settings || {};
    $("#ver").textContent = S.init.version;
    $("#aboutVer").textContent = S.init.version || "4.5";
    if ($("#aboutVer2")) $("#aboutVer2").textContent = S.init.version || "4.5";
    S.mode = ["machine", "local", "cloud"].includes(st.mode) ? st.mode : "machine";
    S.provider = st.cloud_provider || "deepseek";
    S.preset = st.local_model || null;
    $("#useGpu").checked = st.local_gpu !== false;

    bindUi();
    renderProviders();
    applyProvider(S.provider, true);
    renderMachine();
    renderPresets();
    selectMode(S.mode, true);
    fillSettings();
    loadHardware().catch((err) => {
      console.warn("Kotodama: не удалось опросить оборудование:", err);
      const hwText = $("#hwText");
      if (hwText) hwText.textContent = "Не удалось опросить оборудование компьютера.";
    });
    if (st.game_dir) detectGame(st.game_dir, true);
    updateRunState();
    loadQueue();
    updateQueueBadge();
    api().overlay_status().then((x) => {
      S.liveSt = x;
      const dot = $("#navLiveDot");
      if (dot) dot.classList.toggle("hidden", !x.running);
    }).catch((err) => console.warn("Kotodama: не удалось получить состояние Live:", err));
    if (st.check_updates) setTimeout(() => { if (!S.updateBusy) checkUpdate(false); }, 1800);
  } catch (err) {
    bootStarted = false;
    showBootError(err);
  }
}

function renderUpdateState(info) {
  const cur = $("#updateCurrentVer");
  const current = String((info && info.current_version) || (S.init && S.init.version) || "").replace(/^v/i, "").replace(/-rust$/i, "");
  if (cur) cur.textContent = current ? "v" + current : "—";
  const latest = $("#updateLatestVer");
  if (latest) latest.textContent = info && info.latest_version ? "v" + info.latest_version : "—";
  const status = $("#updateStatus");
  const installBtn = $("#updateInstallBtn");
  const releaseBtn = $("#updateReleaseBtn");
  const notes = $("#updateNotes");
  if (!info) {
    if (status) status.textContent = "Нажмите «Проверить обновления».";
    if (installBtn) installBtn.classList.add("hidden");
    if (releaseBtn) releaseBtn.classList.add("hidden");
    if (notes) { notes.style.display = "none"; notes.textContent = ""; }
    return;
  }
  if (status) {
    status.textContent = info.has_update
      ? (info.install_available
        ? `Доступно обновление v${info.latest_version}. Установлена версия v${info.current_version}.`
        : `Доступно обновление v${info.latest_version}, но в релизе нет подходящего Kotodama.exe с SHA-256. Скачайте его вручную со страницы релиза.`)
      : `Установлена последняя версия v${info.latest_version}.`;
  }
  if (installBtn) {
    installBtn.classList.toggle("hidden", !info.has_update);
    installBtn.disabled = !info.install_available || !!S.updateBusy;
    installBtn.title = info.install_available
      ? "Скачать обновление с GitHub, проверить SHA-256 и перезапустить Kotodama"
      : "В релизе нет подходящего Kotodama.exe";
  }
  if (releaseBtn) releaseBtn.classList.toggle("hidden", !info.release_url);
  if (notes) {
    const body = String(info.notes || "").trim();
    notes.style.display = body ? "block" : "none";
    notes.textContent = body;
  }
}

async function checkUpdate(showResult = true) {
  if (!S.init || S.updateBusy) return;
  S.updateBusy = true;
  const btn = $("#updateCheckBtn");
  const status = $("#updateStatus");
  if (btn) { btn.disabled = true; btn.classList.add("spin"); }
  if (status) status.textContent = "Проверяю обновления на GitHub…";
  try {
    const info = await api().update_check();
    if (!info || !info.ok) throw new Error((info && info.error) || "GitHub не ответил");
    S.updateInfo = info;
    S.updateBusy = false;
    renderUpdateState(info);
    if (info.has_update) toast(`Доступно обновление Kotodama v${info.latest_version}. Откройте «Настройки → Обновления».`);
    else if (showResult) toast(`Установлена последняя версия Kotodama v${info.latest_version}.`);
  } catch (err) {
    S.updateBusy = false;
    if (status) status.textContent = "Не удалось проверить обновления: " + (err && err.message ? err.message : String(err));
    if (showResult) toast("Не удалось проверить обновления: " + (err && err.message ? err.message : String(err)), true);
  } finally {
    S.updateBusy = false;
    if (btn) { btn.disabled = false; btn.classList.remove("spin"); }
    const installBtn = $("#updateInstallBtn");
    if (installBtn && S.updateInfo) installBtn.disabled = !S.updateInfo.install_available || !!S.updateBusy;
  }
}

function requestUpdateInstall() {
  const info = S.updateInfo;
  if (!info || !info.has_update) return toast("Сначала проверьте обновления.", true);
  if (!info.install_available) return toast("В релизе нет подходящего Kotodama.exe с SHA-256.", true);
  if (S.running || S.busy) return toast("Дождитесь завершения текущей задачи.", true);
  const size = info.asset_size ? ` (${(Number(info.asset_size) / 1048576).toFixed(1)} МБ)` : "";
  confirmBox(
    `Установить Kotodama v${info.latest_version}?`,
    `Будет скачан Kotodama.exe${size}, проверен его SHA-256, затем программа закроется и автоматически перезапустится. Файлы игр и проекты не изменятся.`,
    runUpdateInstall
  );
}

async function runUpdateInstall() {
  if (S.updateBusy) return;
  S.updateBusy = true;
  S.busy = true;
  const checkBtn = $("#updateCheckBtn");
  const installBtn = $("#updateInstallBtn");
  const status = $("#updateStatus");
  if (checkBtn) checkBtn.disabled = true;
  if (installBtn) installBtn.disabled = true;
  if (status) status.textContent = "Скачиваю обновление с GitHub и проверяю SHA-256…";
  updateRunState();
  try {
    const r = await api().update_install();
    if (!r || !r.ok) throw new Error((r && r.error) || "Не удалось установить обновление");
    if (r.up_to_date) {
      S.updateInfo.has_update = false;
      S.updateInfo.latest_version = r.version || S.updateInfo.latest_version;
      S.updateBusy = false;
      S.busy = false;
      renderUpdateState(S.updateInfo);
      toast(r.message || "Установлена последняя версия.");
      updateRunState();
      return;
    }
    S.updateInfo.has_update = false;
    if (status) status.textContent = r.message || "Обновление скачано. Перезапускаю Kotodama…";
    toast(r.message || "Kotodama перезапускается…");
  } catch (err) {
    S.updateBusy = false;
    S.busy = false;
    if (status) status.textContent = "Не удалось установить обновление: " + (err && err.message ? err.message : String(err));
    toast("Не удалось установить обновление: " + (err && err.message ? err.message : String(err)), true);
    if (checkBtn) checkBtn.disabled = false;
    if (installBtn) installBtn.disabled = false;
    updateRunState();
  }
}

/* ---------------- навигация ---------------- */

function showPage(name) {
  let pendingLoad = null;
  // В Kotodama Studio можно оставаться на главном экране и во время работы
  if (S.running && name === "main" && !S.inRun && !S.inQueue && !S.busy) {
    S.running = false;
    if (S.game) detectGame(S.game.path, true);
  }
  $$(".page").forEach((p) => p.classList.toggle("active", p.id === "page-" + name));
  $$(".nav-item").forEach((b) => {
    const isActive = b.dataset.page === name || (name === "run" && b.dataset.page === "main");
    b.classList.toggle("active", isActive);
    if (isActive) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  });
  const contentEl = $(".content");
  if (contentEl) {
    contentEl.classList.toggle("studio-page-main", name === "main");
    contentEl.classList.toggle("studio-page-editor", name === "editor");
  }
  const sectionNames = {
    main: "Русификация",
    editor: "Редактор строк",
    games: "Мои игры",
    queue: "Очередь задач",
    glossary: "Глоссарий",
    fonts: "Шрифты",
    live: "Живой перевод",
    models: "Модели нейросетей",
    settings: "Настройки",
    run: "Процесс перевода"
  };
  const crumbSec = $("#topbarCrumbSection");
  if (crumbSec && sectionNames[name]) {
    crumbSec.textContent = sectionNames[name];
  }
  if (name === "editor") { if (typeof loadStringEditor === "function") loadStringEditor(); else if (window.loadStringEditor) window.loadStringEditor(); }
  if (name === "models") renderModels();
  if (name === "games") loadLibrary(false);
  if (name === "settings") renderLibFolders();
  if (name === "queue") loadQueue();
  if (name === "glossary") pendingLoad = loadGlossary();
  if (name === "fonts") loadFonts();
  if (name === "live") startLivePolling(); else stopLivePolling();
  $(".content").scrollTop = 0;
  const studioLeft = $(".studio-pane-left");
  if (studioLeft && name === "main") studioLeft.scrollTop = 0;
  return pendingLoad;
}

function bindUi() {
  $$(".nav-item").forEach((b) => b.addEventListener("click", () => showPage(b.dataset.page)));
  const railLogo = $("#studioRailLogo");
  if (railLogo) railLogo.addEventListener("click", () => showPage("main"));
  const studioAllStringsLink = $("#studioAllStringsLink");
  if (studioAllStringsLink) studioAllStringsLink.addEventListener("click", () => showPage("editor"));
  const queueGoGamesBtn = $("#queueGoGamesBtn");
  if (queueGoGamesBtn) queueGoGamesBtn.addEventListener("click", () => showPage("games"));
  const fontGoGamesBtn = $("#fontGoGamesBtn");
  if (fontGoGamesBtn) fontGoGamesBtn.addEventListener("click", () => showPage("games"));
  const searchBtn = $("#studioSearchBtn");
  if (searchBtn) {
    searchBtn.addEventListener("click", () => {
      if (typeof openCommandPalette === "function") openCommandPalette();
      else {
        showPage("games");
        const s = $("#gameSearch");
        if (s) { s.focus(); s.select(); }
      }
    });
  }
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && (e.key === "k" || e.key === "K" || e.code === "KeyK")) {
      e.preventDefault();
      if (typeof openCommandPalette === "function") openCommandPalette();
      else {
        showPage("games");
        const s = $("#gameSearch");
        if (s) { s.focus(); s.select(); }
      }
    }
  });
  $$("[data-close]").forEach((b) => b.addEventListener("click", () => b.closest(".modal").classList.add("hidden")));
  $$(".modal").forEach((m) => m.addEventListener("mousedown", (e) => { if (e.target === m) m.classList.add("hidden"); }));
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") $$(".modal").forEach((m) => m.classList.add("hidden")); });
  const modalFocusReturn = new WeakMap();
  const openModals = new WeakSet();
  const modalFocusableSelector = 'button:not([disabled]), [href], input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
  const visibleModal = () => $$(".modal").filter((m) => !m.classList.contains("hidden")).pop() || null;
  const syncModalInert = () => {
    const app = document.querySelector(".app");
    if (!app) return;
    const hasModal = !!visibleModal();
    app.inert = hasModal;
    if (hasModal) app.setAttribute("aria-hidden", "true");
    else app.removeAttribute("aria-hidden");
  };
  const focusModalFirst = (m) => {
    const first = Array.from(m.querySelectorAll(modalFocusableSelector)).find((el) => el.getClientRects().length);
    if (first) first.focus();
  };
  const modalObserver = new MutationObserver((records) => {
    for (const record of records) {
      const m = record.target;
      const isOpen = !m.classList.contains("hidden");
      if (isOpen && !openModals.has(m)) {
        openModals.add(m);
        modalFocusReturn.set(m, document.activeElement);
        setTimeout(() => focusModalFirst(m), 0);
      } else if (!isOpen && openModals.has(m)) {
        openModals.delete(m);
        setTimeout(() => {
          if (visibleModal()) return;
          const previous = modalFocusReturn.get(m);
          if (previous && previous.isConnected) previous.focus();
        }, 0);
      }
    }
    syncModalInert();
  });
  $$(".modal").forEach((m) => modalObserver.observe(m, { attributes: true, attributeFilter: ["class"] }));
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Tab") return;
    const m = visibleModal();
    if (!m) return;
    const items = Array.from(m.querySelectorAll(modalFocusableSelector)).filter((el) => el.getClientRects().length);
    if (!items.length) { event.preventDefault(); m.focus(); return; }
    const first = items[0];
    const last = items[items.length - 1];
    if (!m.contains(document.activeElement)) { event.preventDefault(); first.focus(); }
    else if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
  });
  const trayCloseTray = $("#trayCloseTray");
  if (trayCloseTray) trayCloseTray.addEventListener("click", () => resolveTrayClose("tray"));
  const trayCloseExit = $("#trayCloseExit");
  if (trayCloseExit) trayCloseExit.addEventListener("click", () => resolveTrayClose("exit"));

  // игра
  $("#pickGame").addEventListener("click", pickGame);
  $("#changeGame").addEventListener("click", pickGame);

  // способы
  $$(".mode").forEach((m) => m.addEventListener("click", () => selectMode(m.dataset.mode)));

  // машинный
  $("#mtDownload").addEventListener("click", async () => {
    const r = await api().download_machine();
    if (!r.ok) return toast(r.error, true);
    startDownloadUi("machine");
  });

  // локальная нейросеть
  $("#useGpu").addEventListener("change", () => {
    api().save_settings({ local_gpu: $("#useGpu").checked });
    updateStudioModelDisplay();
  });

  // облако
  $("#cloudUrl").addEventListener("change", () => saveCloud());
  $("#cloudModel").addEventListener("change", () => saveCloud());
  $("#cloudModel").addEventListener("input", markModelPick);
  $("#modelPick").addEventListener("click", (e) => {
    const b = e.target.closest("[data-model]");
    if (!b) return;
    e.preventDefault();
    $("#cloudModel").value = b.dataset.model;
    markModelPick();
    saveCloud();
  });
  $("#cloudKey").addEventListener("change", storeKey);
  $("#rememberKey").addEventListener("change", storeKey);
  $("#toggleKey").addEventListener("click", () => {
    const k = $("#cloudKey");
    k.type = k.type === "password" ? "text" : "password";
  });
  $("#keyLink").addEventListener("click", async (e) => {
    e.preventDefault();
    const p = provider();
    if (!p || !p.key_url) return;
    try {
      const r = await api().open_url(p.key_url);
      if (r && r.ok === false) toast(r.error || "Не удалось открыть страницу получения ключа", true);
    } catch (err) {
      toast("Не удалось открыть страницу получения ключа: " + err, true);
    }
  });
  $("#refreshModels").addEventListener("click", refreshModels);
  $("#testCloud").addEventListener("click", testCloud);

  // запуск
  $("#startBtn").addEventListener("click", handleStartBtnClick);
  $("#previewBtn").addEventListener("click", () => openPreview(0));
  const studioAgain = $("#studioPvAgainBtn");
  if (studioAgain) studioAgain.addEventListener("click", () => openPreview((S.pvRound || 0) + 1));
  const studioGo = $("#studioPvGoBtn");
  if (studioGo) studioGo.addEventListener("click", () => {
    const pvBar = $("#studioPreviewBar");
    if (pvBar) pvBar.classList.add("hidden");
    start();
  });
  const studioClose = $("#studioPvCloseBtn");
  if (studioClose) studioClose.addEventListener("click", () => {
    const pvBar = $("#studioPreviewBar");
    if (pvBar) pvBar.classList.add("hidden");
    if (S.game) {
      api().get_stream_entries(S.game.path).then(se => {
        if (se && se.ok && se.entries && se.entries.length > 0) {
          renderStudioStream(se.entries);
        } else {
          renderStudioEmpty(S.game.name, S.game.total || 0);
        }
      });
    }
  });
  const studioPvStop = $("#studioPvStopBtn");
  if (studioPvStop) studioPvStop.addEventListener("click", async () => {
    studioPvStop.disabled = true;
    const pvDesc = $("#studioPreviewDesc");
    if (pvDesc) pvDesc.textContent = "Останавливаю пробный перевод…";
    try {
      await api().cancel_task();
    } catch (err) {
      studioPvStop.disabled = false;
      toast("Не удалось остановить пробный перевод: " + err, true);
    }
  });
  $("#pvAgain").addEventListener("click", () => openPreview((S.pvRound || 0) + 1));
  $("#pvGo").addEventListener("click", () => { $("#previewModal").classList.add("hidden"); start(); });
  $("#restoreBtn").addEventListener("click", () => restoreGame(S.game && S.game.path));
  $("#stopBtn").addEventListener("click", () => {
    api().cancel_task();
    $("#stopBtn").disabled = true;
    $("#progressMsg").textContent = "Останавливаю… (текущий запрос будет завершён)";
  });
  if ($("#studioStopBtn")) {
    $("#studioStopBtn").addEventListener("click", () => {
      api().cancel_task();
      $("#studioStopBtn").disabled = true;
      const msg = $("#studioStageMsg");
      if (msg) msg.textContent = "Останавливаю… (текущий запрос будет завершён)";
    });
  }
  if ($("#studioResOpen")) $("#studioResOpen").addEventListener("click", () => S.game && api().open_folder(S.game.path));
  if ($("#studioResEditor")) $("#studioResEditor").addEventListener("click", () => showPage("editor"));
  if ($("#studioResUntranslated")) $("#studioResUntranslated").addEventListener("click", () => S.game && openUntranslated(S.game.path));
  if ($("#studioResExport")) $("#studioResExport").addEventListener("click", () => openExport());
  if ($("#studioResRestore")) $("#studioResRestore").addEventListener("click", () => S.game && restoreGame(S.game.path, true));
  if ($("#studioResClose")) $("#studioResClose").addEventListener("click", () => {
    const rb = $("#studioResultBanner");
    if (rb) rb.classList.add("hidden");
  });
  $("#resBack").addEventListener("click", () => { S.running = false; showPage("main"); if (S.game) detectGame(S.game.path, true); });
  $("#resOpen").addEventListener("click", () => S.game && api().open_folder(S.game.path));
  $("#resRestore").addEventListener("click", () => restoreGame(S.game && S.game.path, true));
  if ($("#resDelete")) $("#resDelete").addEventListener("click", () => deleteTranslation(S.game && S.game.path, true));
  if ($("#retranslateBtn")) $("#retranslateBtn").addEventListener("click", () => retranslateGame(S.game && S.game.path));
  if ($("#deleteTranslationBtn")) $("#deleteTranslationBtn").addEventListener("click", () => deleteTranslation(S.game && S.game.path));

  // мои игры
  $("#pickFromLib").addEventListener("click", () => showPage("games"));
  $("#changeFromLib").addEventListener("click", () => showPage("games"));

  // ============ Studio Interactivity ============
  // Model Selector Box dropdown toggle
  const studioModelBox = $("#studioModelSelectBox");
  const studioModelDropdown = $("#studioPresetsDropdown");
  const studioModelArrow = $("#studioModelArrow");
  if (studioModelBox && studioModelDropdown) {
    studioModelBox.addEventListener("click", () => {
      const isHidden = studioModelDropdown.classList.toggle("hidden");
      studioModelBox.setAttribute("aria-expanded", String(!isHidden));
      if (studioModelArrow) studioModelArrow.style.transform = isHidden ? "none" : "rotate(180deg)";
    });
    studioModelBox.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      studioModelBox.click();
    });
  }

  // Studio mini modes selector (Нейросеть ПК / Облако / Машинный)
  $$(".mode-mini").forEach((btn) => {
    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      $$(".mode-mini").forEach((b) => b.classList.toggle("active", b === btn));
      const m = btn.dataset.mode;
      selectMode(m);
      updateStudioModelDisplay();
      if (m === "cloud" && studioModelDropdown) {
        const p = provider();
        const hasKey = (S.init && S.init.saved_keys && S.init.saved_keys[S.provider]) || ($("#cloudKey") && $("#cloudKey").value.trim());
        if (p && p.needs_key && !hasKey) {
          studioModelDropdown.classList.remove("hidden");
          if (studioModelBox) studioModelBox.setAttribute("aria-expanded", "true");
          if (studioModelArrow) studioModelArrow.style.transform = "rotate(180deg)";
        }
      }
    });
  });

  // Stylistic switches (18+ Uncensored, Gender agreement, PT Sans font, Anime style)
  let hasStoredStyles = false;
  try { hasStoredStyles = localStorage.getItem("kotodama_styles") !== null; } catch (e) {}
  if (!hasStoredStyles) {
    S.styles = ["uncensored", "gender", "font"];
    try { localStorage.setItem("kotodama_styles", JSON.stringify(S.styles)); } catch (e) {}
  } else if (!Array.isArray(S.styles)) {
    S.styles = [];
  }
  // Sync font switch with backend auto_font setting
  if (S.init && S.init.settings && S.init.settings.auto_font === false) {
    S.styles = S.styles.filter((x) => x !== "font");
  }
  if (api().set_styles) {
    api().set_styles(S.styles).catch(() => {});
  }
  $$(".pill-switch[data-stylename]").forEach((sw) => {
    const sname = sw.dataset.stylename;
    sw.classList.toggle("active", S.styles.includes(sname));
    sw.setAttribute("aria-checked", S.styles.includes(sname) ? "true" : "false");
    sw.addEventListener("click", (e) => {
      e.stopPropagation();
      const nowActive = sw.classList.toggle("active");
      sw.setAttribute("aria-checked", nowActive ? "true" : "false");
      if (nowActive) {
        if (!S.styles.includes(sname)) S.styles.push(sname);
      } else {
        S.styles = S.styles.filter((x) => x !== sname);
      }
      try { localStorage.setItem("kotodama_styles", JSON.stringify(S.styles)); } catch (err) {}
      if (api().set_styles) api().set_styles(S.styles).catch(() => {});
      if (sname === "font") {
        if ($("#setAutoFont")) $("#setAutoFont").checked = nowActive;
        if (S.init && S.init.settings) S.init.settings.auto_font = nowActive;
        api().save_settings({ auto_font: nowActive });
      }
      const labels = {
        uncensored: "18+ Без цензуры",
        anime: "Аниме-стиль (-тян/-кун)",
        rpg: "Фэнтези и RPG",
        scifi: "Киберпанк и Sci-Fi",
        literary: "Литературный слог",
        historical: "Исторический колорит",
        gender: "Согласование полов",
        font: "Внедрение шрифта PT Sans"
      };
      const hintMode = (S.mode === "machine" && sname !== "font") ? " (активно в режиме Нейросеть ПК / Облако)" : "";
      setKitsuMsg("Правило «" + (labels[sname] || sname) + "»: " + (nowActive ? "Включено" : "Отключено") + hintMode);
    });
    sw.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        sw.click();
      }
    });
  });

  $$(".studio-toggle-row").forEach(row => {
    row.addEventListener("click", (e) => {
      if (e.target.closest(".pill-switch")) return;
      const sw = row.querySelector(".pill-switch");
      if (sw) sw.click();
    });
  });

  const gs = $("#gameSearch");
  const gsc = $("#gameSearchClear");
  if (gs) {
    gs.addEventListener("input", (e) => {
      S.lib.search = e.target.value.trim().toLowerCase();
      if (gsc) gsc.classList.toggle("hidden", !e.target.value.trim());
      renderGames();
    });
    gs.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && gs.value) {
        gs.value = "";
        S.lib.search = "";
        if (gsc) gsc.classList.add("hidden");
        renderGames();
      }
    });
  }
  if (gsc) {
    gsc.addEventListener("click", (e) => {
      e.preventDefault();
      if (gs) { gs.value = ""; gs.focus(); }
      S.lib.search = "";
      gsc.classList.add("hidden");
      renderGames();
    });
  }
  $$("#gameFilters .filter").forEach((b) => b.addEventListener("click", () => {
    const group = b.dataset.filterGroup;
    const value = b.dataset.filterValue;
    if (group === "status") S.lib.status = value;
    else if (group === "engine") S.lib.engine = value;
    else if (group === "service") S.lib.service = value;
    $$(`#gameFilters .filter[data-filter-group="${group}"]`).forEach((x) => {
      const on = x === b;
      x.classList.toggle("active", on);
      x.setAttribute("aria-pressed", on ? "true" : "false");
    });
    renderGames();
  }));
  $("#libRefresh").addEventListener("click", () => loadLibrary(true));
  $("#libAdd").addEventListener("click", async () => {
    const r = await api().library_add("");
    if (r.ok) { upsertGame(r.game); renderGames(); openGame(r.game); }
    else if (r.error) toast(r.error, true);
  });
  $("#libImport").addEventListener("click", () => openImport(""));
  const getHeroGame = () => S.heroSelectedGame || (S.lib && S.lib.games && S.lib.games[0]);
  if ($("#heroDeckPrimary")) $("#heroDeckPrimary").addEventListener("click", () => {
    const g = getHeroGame();
    if (!g) return;
    const act = $("#heroDeckPrimary").dataset.act || (g.russified ? "play" : "russify");
    gameAction(act, g);
  });
  if ($("#heroDeckQueue")) $("#heroDeckQueue").addEventListener("click", () => {
    const g = getHeroGame();
    if (g) gameAction("add_queue", g);
  });
  if ($("#heroDeckFolder")) $("#heroDeckFolder").addEventListener("click", () => {
    const g = getHeroGame();
    if (g) gameAction("folder", g);
  });
  if ($("#heroDeckDetails")) $("#heroDeckDetails").addEventListener("click", () => {
    const g = getHeroGame();
    if (g) openGame(g);
  });
  if ($("#heroDeckScratch")) $("#heroDeckScratch").addEventListener("click", () => {
    const g = getHeroGame();
    if (g) gameAction("translate_from_scratch", g);
  });
  if ($("#heroDeckDelete")) $("#heroDeckDelete").addEventListener("click", () => {
    const g = getHeroGame();
    if (g) gameAction("delete_translation", g);
  });
  $("#localImport").addEventListener("click", (e) => { e.preventDefault(); importLocalModel(S.preset || (S.hw && S.hw.recommended)); });
  $("#setLibAdd").addEventListener("click", async () => {
    const r = await api().library_add_folder();
    if (r.ok) { renderLibFolders(); toast("Папка добавлена — ищу игры"); }
  });
  $("#imPick").addEventListener("click", async () => {
    const d = await api().pick_folder();
    if (!d || !S.imp) return;
    S.imp.game = d;
    $("#imGame").textContent = d;
    const r = await api().import_check(S.imp.path, d);
    setImportCheck(r.ok, r.exact, r.message || r.error);
  });
  $("#imGo").addEventListener("click", runImport);

  // живой перевод
  $("#livePower").addEventListener("click", async () => {
    const btn = $("#livePower");
    if (btn.disabled) return;
    btn.disabled = true;
    const on = S.liveSt && S.liveSt.running;
    try {
      const r = on ? await api().overlay_stop() : await api().overlay_start();
      if (!r || !r.ok) return toast((r && r.error) || "Не удалось изменить состояние живого перевода", true);
      $("#liveSub").textContent = on ? "Выключаю…" : "Запускаю…";
      setTimeout(refreshLive, 900);
    } catch (err) {
      toast("Не удалось изменить состояние живого перевода: " + err, true);
    } finally {
      btn.disabled = false;
    }
  });
  $$("[data-live]").forEach((b) => b.addEventListener("click", async () => {
    const cmd = b.dataset.live;
    const r = await api().overlay_cmd(cmd);
    if (!r.ok) toast(r.error || "Живой перевод не запущен", true);
    else if (cmd.startsWith("mark?list=never")) toast("Эта игра больше не будет переводиться");
    else if (cmd.startsWith("mark")) toast("Окно будет переводиться — вернитесь в игру");
    else if (cmd === "now") toast("Переведу, как только вернётесь в игру");
    refreshLive();
  }));
  $$("#liveMode button").forEach((b) => b.addEventListener("click", async () => {
    if (b.disabled) return;
    b.disabled = true;
    try {
      const r = await api().overlay_settings({ live_mode: b.dataset.mode });
      if (!r || !r.ok) return toast((r && r.error) || "Не удалось сохранить режим живого перевода", true);
      if (S.liveSt && S.liveSt.settings) S.liveSt.settings.live_mode = b.dataset.mode;
      renderLiveSettings();
    } catch (err) {
      toast("Не удалось сохранить режим живого перевода: " + err, true);
    } finally {
      b.disabled = false;
    }
  }));
  const liveRange = (id, key) => {
    const input = $(id);
    if (!input) return;
    input.addEventListener("input", (e) => {
      const v = +e.target.value / 100;
      if (S.liveSt && S.liveSt.settings) S.liveSt.settings[key] = v;
      const seq = ++S.liveSliderSeq;
      S.liveSliderPending[key] = { value: v, seq };
      renderLiveSettings();
      clearTimeout(S["t_" + key]);
      S["t_" + key] = setTimeout(() => {
        api().overlay_settings({ [key]: v }).then((r) => {
          if (r && r.ok === false) throw new Error((r && r.error) || "Не удалось сохранить настройку");
        }).catch((err) => {
          // Drop the optimistic value so the next poll restores the server's.
          if (S.liveSliderPending[key] && S.liveSliderPending[key].seq === seq) delete S.liveSliderPending[key];
          toast("Не удалось сохранить настройку: " + (err && err.message ? err.message : err), true);
        });
      }, 250);
    });
  };
  liveRange("#liveScale", "live_font_scale");
  liveRange("#liveOpacity", "live_opacity");
  $("#liveDeep").addEventListener("change", async (e) => {
    const desired = e.target.checked;
    e.target.disabled = true;
    try {
      const r = await api().overlay_settings({ live_deep: desired });
      if (!r || !r.ok) {
        e.target.checked = !desired;
        return toast((r && r.error) || "Не удалось сохранить режим Live", true);
      }
      if (S.liveSt && S.liveSt.settings) S.liveSt.settings.live_deep = desired;
    } catch (err) {
      e.target.checked = !desired;
      toast("Не удалось сохранить режим Live: " + err, true);
    } finally {
      e.target.disabled = false;
    }
  });
  $("#liveAutostart").addEventListener("change", async (e) => {
    const r = await api().overlay_autostart(e.target.checked);
    if (!r.ok) { toast(r.error, true); e.target.checked = !e.target.checked; }
  });
  const liveHotkeysSave = $("#liveHotkeysSave");
  if (liveHotkeysSave) liveHotkeysSave.addEventListener("click", async () => {
    liveHotkeysSave.disabled = true;
    try { await saveLiveHotkeys(); } finally { liveHotkeysSave.disabled = false; }
  });
  const liveHotkeysReset = $("#liveHotkeysReset");
  if (liveHotkeysReset) liveHotkeysReset.addEventListener("click", async () => {
    liveHotkeysReset.disabled = true;
    try {
      await saveLiveHotkeys({ toggle: "Alt+T", now: "Alt+Y", region: "Alt+R" });
    } finally { liveHotkeysReset.disabled = false; }
  });
  ["#liveHotkeyToggle", "#liveHotkeyNow", "#liveHotkeyRegion"].forEach((selector) => {
    const el = $(selector);
    if (el) el.addEventListener("input", () => { S.liveHotkeysDirty = true; });
  });
  $("#liveOcrInstall").addEventListener("click", async () => {
    const btn = $("#liveOcrInstall");
    if (btn.disabled) return;
    btn.disabled = true;
    try {
      const r = await api().overlay_install_ocr();
      toast(r && r.ok ? "Идёт установка в окне PowerShell — дождитесь «Готово» и нажмите «Проверить снова»" : ((r && r.error) || "Не удалось запустить установку OCR"), !r || !r.ok);
    } catch (err) {
      toast("Не удалось запустить установку OCR: " + err, true);
    } finally {
      btn.disabled = false;
    }
  });
  $("#liveOcrRetry").addEventListener("click", async () => {
    const btn = $("#liveOcrRetry");
    if (btn.disabled) return;
    btn.disabled = true;
    $("#liveOcrText").textContent = "Перезапускаю живой перевод…";
    try {
      const r = await api().overlay_restart();
      if (!r || !r.ok) toast((r && r.error) || "Не удалось перезапустить живой перевод", true);
      else setTimeout(refreshLive, 2500);
    } catch (err) {
      toast("Не удалось перезапустить живой перевод: " + err, true);
    } finally {
      btn.disabled = false;
    }
  });

  // архив-русификатор
  $("#exportBtn").addEventListener("click", () => openExport());
  $("#resExport").addEventListener("click", () => openExport());
  $("#exportPick").addEventListener("click", async () => {
    const d = await api().pick_export_dir();
    if (d) $("#exportDir").textContent = d;
  });
  $("#exportGo").addEventListener("click", runExport);
  $("#exportReveal").addEventListener("click", () => S.exportPath && api().reveal(S.exportPath));


  $("#logReport").addEventListener("click", copyReport);

  // модели и настройки
  $("#clearMem").addEventListener("click", async () => {
    const pick = await choiceBox(
      "Очистить сохранённые переводы?",
      "Будут удалены общая память переводов и все проекты игр (projects/), включая ручные правки и резервные копии. Это действие нельзя отменить.",
      "Всё (TM + проекты)",
      "Только кэш TM"
    );
    if (!pick) return;
    await api().clear_memory(pick === "alt");
    toast(pick === "alt" ? "Память переводов и проекты игр очищены" : "Память переводов очищена");
    renderModels();
  });
  $("#openData").addEventListener("click", () => api().open_data_folder());
  $("#setDataPick").addEventListener("click", async () => {
    const d = await api().pick_folder();
    if (d) {
      const r = await api().save_settings({ data_dir: d });
      await reloadInit(); fillSettings();
      toast((r && r.restart_required) ? "Папка данных изменена — перезапустите программу для применения" : "Папка данных изменена");
    }
  });
  $("#setDataReset").addEventListener("click", async () => {
    const r = await api().save_settings({ data_dir: "" });
    await reloadInit(); fillSettings();
    toast((r && r.restart_required) ? "Папка данных сброшена — перезапустите программу" : "Папка данных сброшена");
  });
  $("#setFontPick").addEventListener("click", async () => {
    const f = await api().pick_file("font");
    if (f) { await api().save_settings({ font_path: f }); S.init.settings.font_path = f; fillSettings(); }
  });
  $("#setFontReset").addEventListener("click", async () => { await api().save_settings({ font_path: "" }); S.init.settings.font_path = ""; fillSettings(); });
  $("#setGgufPick").addEventListener("click", async () => {
    const f = await api().pick_file("gguf");
    if (f) { await api().save_settings({ local_custom_model: f }); S.init.settings.local_custom_model = f; fillSettings(); renderPresets(); }
  });
  $("#setGgufReset").addEventListener("click", async () => { await api().save_settings({ local_custom_model: "" }); S.init.settings.local_custom_model = ""; fillSettings(); renderPresets(); });

  $("#setThreads").addEventListener("change", (e) => api().save_settings({ threads: Math.max(0, +e.target.value || 0) }));
  $("#setParallel").addEventListener("change", (e) => api().save_settings({ cloud_parallel: Math.min(16, Math.max(1, +e.target.value || 4)) }));
  if ($("#setContextMemory")) {
    $("#setContextMemory").addEventListener("change", (e) => {
      S.init.settings.context_memory = e.target.checked;
      api().save_settings({ context_memory: e.target.checked });
    });
  }
  if ($("#setAutoFont")) {
    $("#setAutoFont").addEventListener("change", (e) => {
      const on = e.target.checked;
      S.init.settings.auto_font = on;
      api().save_settings({ auto_font: on });
      const fSw = $("#switchFontFix");
      if (fSw) {
        fSw.classList.toggle("active", on);
        fSw.setAttribute("aria-checked", on ? "true" : "false");
      }
      if (on && !S.styles.includes("font")) S.styles.push("font");
      if (!on) S.styles = S.styles.filter((x) => x !== "font");
      try { localStorage.setItem("kotodama_styles", JSON.stringify(S.styles)); } catch (err) {}
    });
  }
  if ($("#setLlmProfile")) {
    $("#setLlmProfile").addEventListener("change", (e) => {
      S.init.settings.llm_profile = e.target.value;
      api().save_settings({ llm_profile: e.target.value });
      toast("Профиль производительности LLM сохранён");
    });
  }
  if ($("#setCloseBehavior")) {
    $("#setCloseBehavior").addEventListener("change", (e) => {
      const v = e.target.value;
      S.init.settings.close_behavior = v;
      api().save_settings({ close_behavior: v });
      toast(v === "tray" ? "При закрытии окна программа будет сворачиваться в трей"
        : v === "exit" ? "При закрытии окна программа будет закрываться"
        : "При закрытии окна программа спросит, что делать");
    });
  }
  if ($("#setShowKitsu")) {
    $("#setShowKitsu").addEventListener("change", (e) => {
      const show = e.target.checked;
      localStorage.setItem("kotodama_show_kitsu", show ? "true" : "false");
      const km = $("#kitsuMascotCard");
      if (km) km.classList.toggle("hidden", !show);
    });
  }
  if ($("#gameSort")) {
    $("#gameSort").addEventListener("change", () => renderGames());
  }
  if ($("#ggufDiskRefresh")) {
    $("#ggufDiskRefresh").addEventListener("click", () => renderGgufDiskList());
  }
  if ($("#openTmManagerBtn")) {
    $("#openTmManagerBtn").addEventListener("click", () => openTmManager());
  }
}

/* ---------------- игра и Kotodama Studio Stream ---------------- */

let studioStreamSeq = 1;

function renderStudioStream(entries) {
  const box = $("#studioStream");
  if (!box) return;
  box.innerHTML = "";
  if (!entries || !entries.length) {
    renderStudioEmpty(S.game ? S.game.name : "Игра", S.game ? S.game.total : 0);
    return;
  }
  entries.forEach(e => addStudioStreamRow(e, false));
  box.scrollTop = box.scrollHeight;
}

function renderStudioEmpty(title = "Игра", total = 0) {
  const box = $("#studioStream");
  if (!box) return;
  box.innerHTML = `
    <div class="studio-stream-empty">
      <div class="empty-icon"><span class="i" data-icon="sparkles"></span></div>
      <div class="empty-title">Готово к локализации</div>
      <div class="empty-sub">Игра «${esc(title)}» готова к переводу${total ? ` (${total.toLocaleString("ru-RU")} строк)` : ""}. Нажмите «Запустить локализацию», чтобы начать процесс потокового перевода в реальном времени.</div>
    </div>
  `;
}

/* Реальная сводка по выбранному проекту, а не только прогресс текущего запуска. */
function updateProjectProgressUi(counts, message = "") {
  const card = $("#studioProjectProgress");
  if (!card) return;
  const all = Number(counts && counts.all) || 0;
  const empty = Number(counts && counts.empty) || 0;
  const ai = Number(counts && counts.ai) || 0;
  const manual = Number(counts && counts.manual) || 0;
  const errors = Number(counts && counts.error) || 0;
  const done = Math.min(all, Math.max(0, ai + manual));
  const pending = Math.min(all, empty + errors);
  // Failed tag-validation rows are not completed work. They stay pending and
  // are reported separately instead of letting the bar show 100% by mistake.
  const pct = all > 0 ? Math.min(100, Math.round((done / all) * 100)) : 0;
  S.projectCounts = { all, empty, ai, manual, errors, done, pending, pct };
  card.classList.remove("hidden");
  card.classList.toggle("empty-project", all === 0);
  const pctEl = $("#studioProjectPct");
  if (pctEl) pctEl.textContent = all > 0 ? pct + "%" : "—";
  if ($("#quietHeaderPct")) $("#quietHeaderPct").textContent = all > 0 ? pct + "% готово" : "Проект не создан";
  const fill = $("#studioProjectFill");
  if (fill) fill.style.width = pct + "%";
  const bar = $("#studioProjectBar");
  if (bar) bar.setAttribute("aria-valuenow", String(pct));
  const line = $("#studioProjectLine");
  if (line) {
    line.textContent = message || (all > 0
      ? `${done.toLocaleString("ru-RU")} из ${all.toLocaleString("ru-RU")} строк переведено`
        + (errors > 0 ? ` · ${errors.toLocaleString("ru-RU")} с ошибками тегов` : "")
        + ` · ${empty.toLocaleString("ru-RU")} ждут`
      : "Проект ещё не создан — прогресс появится после первого перевода.");
  }
  const setStat = (id, value, alertClass) => {
    const el = $(id);
    if (!el) return;
    el.textContent = value.toLocaleString("ru-RU");
    if (el.parentElement) el.parentElement.classList.toggle(alertClass, value > 0);
  };
  setStat("#studioProjectAi", ai, "info");
  setStat("#studioProjectManual", manual, "ok");
  setStat("#studioProjectEmpty", empty, "warn");
  setStat("#studioProjectErrors", errors, "bad");
  const gcp = $("#gameCardProgress");
  if (gcp) {
    gcp.classList.toggle("hidden", all === 0);
    if (all > 0) {
      if ($("#gameCardPct")) $("#gameCardPct").textContent = pct + "%";
      if ($("#gameCardFill")) $("#gameCardFill").style.width = pct + "%";
      if ($("#gameCardCaption")) $("#gameCardCaption").textContent = `${done.toLocaleString("ru-RU")} из ${all.toLocaleString("ru-RU")} переведено · ${empty.toLocaleString("ru-RU")} ждут` + (errors > 0 ? ` · ${errors.toLocaleString("ru-RU")} с ошибками` : "");
      if ($("#gameStatsLine")) $("#gameStatsLine").textContent = `${all.toLocaleString("ru-RU")} строк · ${empty.toLocaleString("ru-RU")} ждут перевода` + (errors > 0 ? ` · ${errors.toLocaleString("ru-RU")} с ошибками` : "");
    }
  }
  if (typeof updateRunState === "function") updateRunState();
}

async function loadProjectProgress(path) {
  const card = $("#studioProjectProgress");
  if (!card) return;
  if (!path) { card.classList.add("hidden"); return; }
  S.projectCounts = null;
  card.classList.remove("hidden");
  try {
    const r = await api().project_progress(path);
    if (!S.game || S.game.path !== path) return;
    if (r && r.ok && r.counts) updateProjectProgressUi(r.counts);
    else updateProjectProgressUi({}, (r && r.error) || "Откройте редактор строк, чтобы создать проект перевода.");
  } catch (err) {
    if (S.game && S.game.path === path) {
      updateProjectProgressUi({}, "Не удалось загрузить сводку проекта.");
      log("loadProjectProgress error: " + err);
    }
  }
}

function addStudioStreamRow(entry, autoScroll = true) {
  const box = $("#studioStream");
  if (!box) return;
  const empty = box.querySelector(".studio-stream-empty");
  if (empty) box.innerHTML = "";

  const prevActive = box.querySelector(".studio-stream-row.active");
  if (prevActive) prevActive.classList.remove("active");

  const row = document.createElement("div");
  row.className = "studio-stream-row active";

  let spkCls = "col-speaker";
  const spkLower = (entry.speaker || "").toLowerCase();
  if (entry.isSystem || spkLower.includes("система") || spkLower.includes("system")) spkCls += " system";
  else if (spkLower.includes("интерфейс") || spkLower.includes("ui")) spkCls += " ui";
  else if (spkLower.includes("выбор") || spkLower.includes("choice")) spkCls += " choice";

  let statusCls = "status-ai";
  let statusText = entry.status || "ИИ";
  if (statusText === "Одобрено") statusText = "ИИ";
  if (entry.isLive || statusText === "В работе" || statusText === "Генерация") {
    statusCls = "status-live";
  } else if (statusText === "Кэш" || statusText.toLowerCase().includes("кэш")) {
    statusCls = "status-cache";
  } else if (statusText === "В очереди") {
    statusCls = "status-queue";
  } else if (statusText === "Ошибка") {
    statusCls = "status-err";
  } else if (statusText === "Вручную") {
    statusCls = "status-manual";
  }

  const rawId = entry.raw_id || entry.id || "";
  let idDisplay = "";
  const idStr = String(entry.id || "").trim();
  if (/^\#?\d+$/.test(idStr)) {
    idDisplay = idStr.startsWith("#") ? idStr : "#" + idStr;
  } else {
    idDisplay = "#" + String(studioStreamSeq++).padStart(4, "0");
  }

  row.innerHTML = `
    <span class="col-id" title="${esc(rawId || idDisplay)}">${esc(idDisplay)}</span>
    <span class="${spkCls}" title="${esc(entry.speaker || 'Диалог')}">${esc(entry.speaker || 'Диалог')}</span>
    <span class="col-src">${esc(entry.source || '')}</span>
    <span class="col-tr">${esc(entry.translation || '')}</span>
    <span class="col-status ${statusCls}">${esc(statusText)}</span>
  `;

  box.appendChild(row);

  while (box.children.length > 120) {
    box.removeChild(box.firstChild);
  }

  if (autoScroll) {
    box.scrollTop = box.scrollHeight;
  }
}

async function pickGame() {
  const d = await api().pick_folder();
  if (!d) return;
  // This intent is now the newest game selection; a detect started after it
  // (e.g. a library click) must win and this flow must stop.
  const selectionToken = beginGameSelection();
  try {
    const det = await api().detect(d);
    if (selectionToken !== gameSelectionSeq) return;
    if (det && det.ok) {
      await detectGame(d, true);
      return;
    }
    // The library scanner also accepts games with an .exe that use unsupported engines:
    // they can still be played with the live-translation overlay from "Мои игры".
    const add = await api().library_add(d);
    if (selectionToken !== gameSelectionSeq) return;
    if (add && add.ok && add.game) {
      upsertGame(add.game);
      S.heroSelectedGame = add.game;
      showPage("games");
      renderGames();
      toast("Игра добавлена в «Мои игры». Движок не поддерживается файловым переводом — доступен живой перевод.", false);
      return;
    }
    toast((add && add.error) || (det && det.error) || "Не удалось добавить игру из выбранной папки.", true);
  } catch (err) {
    toast("Не удалось добавить игру: " + err, true);
  } finally {
    endGameSelection();
  }
}

let detectGameSeq = 0;
let gameSelectionSeq = 0;
let pendingGameSelections = 0;

function beginGameSelection() {
  gameSelectionSeq++;
  pendingGameSelections++;
  return gameSelectionSeq;
}

function endGameSelection() {
  pendingGameSelections = Math.max(0, pendingGameSelections - 1);
}

async function detectGame(path, quiet = false, options = null) {
  const background = !!(options && options.background);
  // Background refreshes must yield to an explicit click that is still resolving.
  if (background && pendingGameSelections > 0) return false;
  const selectionToken = background ? null : beginGameSelection();
  try {
    return await detectGameRequest(path, quiet, background, selectionToken);
  } finally {
    if (!background) endGameSelection();
  }
}

async function detectGameRequest(path, quiet, background, selectionToken) {
  // Only the most recent request for the latest explicit selection may touch
  // S.game / the Studio UI. A slow detect() response for an older game is ignored.
  const token = ++detectGameSeq;
  const isCurrent = () => token === detectGameSeq &&
    (background || selectionToken === gameSelectionSeq);
  let r;
  try {
    r = await api().detect(path);
  } catch (err) {
    if (isCurrent() && !quiet) toast("Не удалось определить игру: " + (err && err.message ? err.message : err), true);
    return false;
  }
  if (!isCurrent()) return false;
  if (!r || !r.ok) {
    if (!quiet) toast((r && r.error) || "Не удалось определить игру", true);
    S.game = null;
    S.projectCounts = null;
    const progCard = $("#studioProjectProgress");
    if (progCard) progCard.classList.add("hidden");
    $("#gameEmpty").classList.remove("hidden");
    $("#gameInfo").classList.add("hidden");
    const cg = $("#topbarCrumbGame");
    if (cg) cg.textContent = "Выберите игру";
    return updateRunState();
  }
  if (r.moved_from && !quiet) toast(`Взял корень игры — папку, где лежит её .exe: ${r.path}`);
  path = r.path || path;
  const gameTitle = r.name || r.title || (path ? path.split(/[\\/]/).filter(Boolean).pop() : "Игра");
  S.game = { ...r, title: gameTitle, name: gameTitle, path };
  const shortName = (gameTitle.length > 30) ? gameTitle.slice(0, 28) + "…" : gameTitle;
  setKitsuMsg(`«${shortName}» готова к переводу! Движок: ${r.engine}. Выберите режим.`, false);
  const crumbGame = $("#topbarCrumbGame");
  if (crumbGame) {
    const engBadge = r.engine ? `<span class="badge" style="margin-left:6px; font-size:10px; padding:1px 6px; border-radius:4px; background:var(--accent-soft); color:var(--accent); border:1px solid var(--border); font-family:sans-serif;">${esc(r.engine)}</span>` : "";
    crumbGame.innerHTML = `${esc(shortName)} ${engBadge}`;
  }
  $("#gameEmpty").classList.add("hidden");
  $("#gameInfo").classList.remove("hidden");
  $("#gameName").textContent = gameTitle;
  if ($("#gameIconBox")) $("#gameIconBox").textContent = String(gameTitle || "?").trim().charAt(0).toUpperCase();
  $("#gamePath").textContent = path;
  const chips = [`<span class="chip accent">${icon("gamepad")}${esc(r.engine)}</span>`];
  if (r.russified && r.intact === false) chips.push(`<span class="chip warn">${icon("alert")}Перевод слетел после обновления игры</span>`);
  else if (r.russified) chips.push(`<span class="chip ok">${icon("check")}Уже русифицирована</span>`);
  if (r.progress && r.progress.total && !r.russified) {
    const pct = Math.round((r.progress.done / r.progress.total) * 100);
    if (pct > 0 && pct < 100) chips.push(`<span class="chip warn">${icon("pause")}Переведено ${pct}% — можно продолжить</span>`);
  }
  $("#gameChips").innerHTML = chips.join("");
  if (r.engine && r.engine.toLowerCase().includes("ren'py")) {
    api().urm_status(path).then(st => {
      // The user may have picked another game while URM was being checked.
      if (!isCurrent() || !S.game || !samePath(S.game.path, path)) return;
      if (st && st.installed) {
        const c = $("#gameChips");
        if (c && !c.innerHTML.includes("Чит-мод URM")) {
          c.innerHTML += `<span class="chip ok" id="chipUrm" title="Чит-меню доступно в игре по Alt+M">${icon("gear")}Чит-мод URM</span>`;
        }
      }
    }).catch(() => {});
  }
  $("#gameNotes").innerHTML = (r.notes || []).map((n) => `<div class="note">${icon("info")}<span>${esc(n)}</span></div>`).join("");
  
  // Обновление метрик Studio
  const statsLine = $("#gameStatsLine");
  if (statsLine) {
    const linesStr = r.total ? `${r.total} строк` : "Реплики и меню обнаружены";
    const wordsStr = r.words ? ` • ${r.words} слов` : "";
    const filesStr = r.files ? ` • ${r.files} файлов` : "";
    statsLine.textContent = `${linesStr}${wordsStr}${filesStr}`;
  }
  const studioSt = $("#studioGameStatus");
  if (studioSt) {
    if (r.russified && r.intact === false) {
      studioSt.textContent = "Требует обновления";
      studioSt.className = "studio-card-badge warn";
    } else if (r.russified) {
      studioSt.textContent = "Русифицирована";
      studioSt.className = "studio-card-badge ok";
    } else {
      studioSt.textContent = "Готова к запуску";
      studioSt.className = "studio-card-badge ok";
    }
  }

  const tot = (r.progress && r.progress.total) || r.total || 0;
  const done = (r.progress && r.progress.done) || (r.russified ? tot : 0);
  const pct = tot > 0 ? Math.round((done / tot) * 100) : (r.russified ? 100 : 0);

  $$(".js-progress-pct").forEach(el => el.textContent = pct + "%");
  $$(".js-progress-fill").forEach(el => setProgressFillWidth(el, pct));
  const progLines = $("#progressLines");
  if (progLines) {
    progLines.textContent = `${done.toLocaleString("ru-RU")} / ${tot.toLocaleString("ru-RU")} строк`;
  }

  const spdEl = $("#studioSpeedStat");
  const etaEl = $("#studioEtaStat");
  const slotsEl = $("#studioSlotsStat");

  if (r.russified) {
    if (spdEl) spdEl.textContent = "Готово";
    if (etaEl) etaEl.textContent = "Завершено";
  } else if (done > 0 && done < tot) {
    if (spdEl) spdEl.textContent = "Ожидание";
    if (etaEl) etaEl.textContent = "Продолжить";
  } else {
    if (spdEl) spdEl.textContent = "Ожидание";
    if (etaEl) etaEl.textContent = "Готово к запуску";
  }

  if (slotsEl) {
    if (S.mode === "local") slotsEl.textContent = (S.init && S.init.settings && S.init.settings.local_gpu === false) ? "4 (CPU)" : "2 (CUDA)";
    else if (S.mode === "cloud") slotsEl.textContent = "Параллельно (Cloud)";
    else slotsEl.textContent = "Параллельно (Web)";
  }

  // Загрузка реальных строк в инспектор Studio
  loadProjectProgress(path);
  try {
    const se = await api().get_stream_entries(path);
    if (!isCurrent()) return false;
    if (se && se.ok && se.entries && se.entries.length > 0) {
      renderStudioStream(se.entries);
    } else {
      renderStudioEmpty(gameTitle, tot);
    }
  } catch (err) {
    if (!isCurrent()) return false;
    renderStudioEmpty(gameTitle, tot);
  }

  updateRunState();
  return true;
}

/* ---------------- способы перевода ---------------- */

function updateStudioModelDisplay() {
  const mName = $("#studioModelName");
  const mSub = $("#studioModelSub");
  const mBadge = $("#studioModelBadge");
  if (!mName || !mSub) return;
  if (S.mode === "local") {
    const useGpu = $("#useGpu") ? $("#useGpu").checked : true;
    const hasGpu = S.hw && Array.isArray(S.hw.gpus) && S.hw.gpus.length > 0;
    if (mBadge) mBadge.textContent = (useGpu && hasGpu) ? "CUDA" : (useGpu ? "GPU/CPU" : "CPU");
    const p = (S.init && S.init.presets) ? S.init.presets.find((x) => x.id === S.preset) : null;
    if (p) {
      mName.textContent = p.title;
      mSub.textContent = p.description || "Без цензуры • Локальная нейросеть";
    } else {
      mName.textContent = "Qwen 2.5 14B Q5 (Abliterated)";
      mSub.textContent = "Без цензуры • 11.5 ГБ VRAM • FlashAttention";
    }
  } else if (S.mode === "cloud") {
    if (mBadge) mBadge.textContent = "CLOUD API";
    const cm = $("#cloudModel") ? $("#cloudModel").value.trim() : "";
    mName.textContent = cm || "DeepSeek-V3 / Qwen-2.5-72B";
    mSub.textContent = "Облачный перевод • " + (provider() ? provider().title : "OpenAI");
  } else if (S.mode === "machine") {
    if (mBadge) mBadge.textContent = "OFFLINE";
    mName.textContent = "Машинный перевод (OPUS-MT)";
    mSub.textContent = "Офлайн • Без цензуры • Мгновенная скорость";
  }
}

function selectMode(mode, silent = false) {
  S.mode = mode;
  $$(".mode").forEach((m) => m.classList.toggle("active", m.dataset.mode === mode));
  $$(".mode-mini").forEach((m) => m.classList.toggle("active", m.dataset.mode === mode));
  $$(".mode, .mode-mini").forEach((m) => m.setAttribute("aria-pressed", m.classList.contains("active") ? "true" : "false"));
  ["machine", "local", "cloud"].forEach((m) => {
    const p = $("#panel-" + m);
    if (p) p.classList.toggle("hidden", m !== mode);
  });
  if (!silent) api().save_settings({ mode });
  updateStudioModelDisplay();
  updateRunState();
}

function renderMachine() {
  const m = S.init.machine;
  const dl = S.downloads.machine;
  $("#mtDot").className = "dot " + (m.installed ? "ok" : "warn");
  $("#mtText").textContent = m.installed
    ? `Установлена (${m.size_mb} МБ) — работает офлайн.`
    : `Не скачана. Скачается автоматически при первом запуске (~${m.download_mb} МБ).`;
  $("#mtDownload").classList.toggle("hidden", m.installed);
  $("#mtDownload").disabled = !!dl;
}

async function loadHardware() {
  S.hw = await api().hardware();
  const g = S.hw.gpus || [];
  let text = `ОЗУ ${Math.round(S.hw.ram_gb)} ГБ`;
  if (g.length) text += " · " + g.map((x) => `${x.name} (${Math.round(x.vram_gb)} ГБ)`).join(", ");
  else if (!S.hw.gpu_known) text += " · видеокарта определится после установки движка нейросети";
  else if (S.hw.gpu_error) text += " · видеокарту не удалось опросить (" + S.hw.gpu_error + ") — нейросеть будет работать на процессоре";
  else text += " · видеокарта не найдена — нейросеть будет работать на процессоре";
  $("#hwText").textContent = "Ваш ПК: " + text;
  const gpuChipText = $("#topbarGpuText");
  if (gpuChipText && S.hw) {
    if (g.length) {
      const gName = g[0].name.replace(/NVIDIA GeForce |NVIDIA /gi, "").trim();
      gpuChipText.textContent = `CUDA 13.5 • ${gName} (${Math.round(g[0].vram_gb)} GB)`;
    } else {
      gpuChipText.textContent = `CPU • ${Math.round(S.hw.ram_gb)} GB RAM`;
    }
  }
  if (!S.preset) S.preset = S.hw.recommended;
  renderPresets();
}

function renderPresets() {
  const custom = S.init.settings.local_custom_model;
  const rec = S.hw ? S.hw.recommended : null;
  const box = $("#presets");
  if (custom) {
    box.innerHTML = `<div class="preset active"><span class="radio"></span><div class="grow">
      <div class="preset-title"><b>Своя модель</b><span class="chip">GGUF</span></div>
      <div class="muted mono">${esc(custom)}</div></div>
      <div class="preset-side"><span class="muted small">изменить — в настройках</span></div></div>`;
    return;
  }
  const gpuVram = S.hw && Array.isArray(S.hw.gpus) && S.hw.gpus.length > 0 ? Number(S.hw.gpus[0].vram_gb || 0) : 0;
  box.innerHTML = S.init.presets.map((p) => {
    const dl = S.downloads["local:" + p.id];
    const status = p.installed
      ? `<span class="chip ok">${icon("check")}Скачана</span>`
      : `<button class="btn sm" data-dl="${p.id}" ${dl || S.busy ? "disabled" : ""}>${icon("download")}${p.partial
        ? `Продолжить · ${(p.partial / 1e9).toFixed(1)} из ${p.size_gb.toFixed(1)} ГБ` : p.size_gb.toFixed(1) + " ГБ"}</button>`;
    let vramBadge = "";
    if (gpuVram > 0) {
      if (gpuVram >= p.size_gb + 1.1) {
        vramBadge = `<span class="preset-vram-pill ok" title="Полностью помещается в ${Math.round(gpuVram)} ГБ VRAM">Помещается в GPU</span>`;
      } else if (gpuVram >= p.size_gb * 0.6) {
        vramBadge = `<span class="preset-vram-pill warn" title="Частичный офлоад в ОЗУ (${Math.round(gpuVram)} ГБ VRAM)">Частично в GPU</span>`;
      } else {
        vramBadge = `<span class="preset-vram-pill bad" title="Мало VRAM (${Math.round(gpuVram)} ГБ) — медленнее на CPU">Только CPU</span>`;
      }
    }
    return `<div class="preset ${S.preset === p.id ? "active" : ""}" data-preset="${p.id}">
      <span class="radio"></span>
      <div class="grow">
        <div class="preset-title"><b>${esc(p.title)}</b>${vramBadge}${rec === p.id ? '<span class="chip accent">рекомендуется для вашего ПК</span>' : ""}</div>
        <div class="muted">${esc(p.description)}</div>
      </div>
      <div class="preset-side">${status}<span class="muted small">от ${p.min_ram_gb} ГБ ОЗУ</span></div>
    </div>`;
  }).join("");
  $$(".preset[data-preset]", box).forEach((el) => el.addEventListener("click", (e) => {
    if (e.target.closest("[data-dl]")) return;
    S.preset = el.dataset.preset;
    api().save_settings({ local_model: S.preset });
    renderPresets();
  }));
  $$("[data-dl]", box).forEach((b) => b.addEventListener("click", async () => {
    S.preset = b.dataset.dl;
    api().save_settings({ local_model: S.preset });
    const r = await api().download_local(b.dataset.dl);
    if (!r.ok) return toast(r.error, true);
    startDownloadUi("local:" + b.dataset.dl);
  }));
  updateStudioModelDisplay();
}

/* ---------------- облако ---------------- */

const provider = () => S.init.providers.find((p) => p.id === S.provider);

function renderProviders() {
  $("#providers").innerHTML = S.init.providers.map((p) =>
    `<button class="prov ${p.id === S.provider ? "active" : ""}" data-prov="${p.id}">${esc(p.title)}${S.init.saved_keys[p.id] ? '<span class="saved">●</span>' : ""}</button>`).join("");
  $$("[data-prov]").forEach((b) => b.addEventListener("click", () => applyProvider(b.dataset.prov)));
}

function applyProvider(id, fromSettings = false) {
  S.provider = id;
  const p = provider() || S.init.providers[0];
  const st = S.init.settings;
  const same = fromSettings && st.cloud_provider === id;
  $("#cloudUrl").value = same && st.cloud_base_url ? st.cloud_base_url : p.base_url;
  $("#cloudModel").value = same && st.cloud_model ? st.cloud_model : p.model;
  $("#cloudKey").value = "";
  $("#cloudKey").placeholder = S.init.saved_keys[id] ? "•••••••• ключ сохранён (введите новый, чтобы заменить)" : (p.needs_key ? "вставьте ключ" : "не нужен");
  $("#keyLink").classList.toggle("hidden", !p.key_url);
  $("#keyLink").textContent = p.needs_key ? "где взять ключ" : "сайт";
  const regionalHint = id === "gemini"
    ? "Если Google AI Studio недоступен в вашем регионе, выберите DeepSeek или OpenRouter."
    : "";
  $("#providerNote").textContent = [p.note, regionalHint].filter(Boolean).join(" ");
  $("#modelList").innerHTML = "";
  renderModelPick([]);
  $("#modelHint").textContent = "Нажмите ⟳, чтобы загрузить актуальный список моделей провайдера.";
  $("#testResult").textContent = "";
  $$(".prov").forEach((b) => b.classList.toggle("active", b.dataset.prov === id));
  if (!fromSettings) saveCloud();
}

function saveCloud() {
  S.init.settings.cloud_provider = S.provider;
  S.init.settings.cloud_base_url = $("#cloudUrl").value.trim();
  S.init.settings.cloud_model = $("#cloudModel").value.trim();
  api().save_settings({ cloud_provider: S.provider, cloud_base_url: S.init.settings.cloud_base_url, cloud_model: S.init.settings.cloud_model });
  updateStudioModelDisplay();
  updateRunState();
}

async function storeKey() {
  const key = $("#cloudKey").value.trim();
  const remember = $("#rememberKey").checked;
  if (!key && !S.init.saved_keys[S.provider]) return;
  if (!key && remember) return;
  const r = await api().set_api_key(S.provider, key, remember);
  S.init.saved_keys[S.provider] = r.saved;
  renderProviders();
  updateRunState();
}

async function refreshModels() {
  const btn = $("#refreshModels");
  btn.classList.add("spin");
  try {
    const r = await api().list_models(S.provider, $("#cloudUrl").value.trim(), $("#cloudKey").value.trim());
    if (!r || !r.ok) {
      $("#modelHint").textContent = "Не удалось получить список: " + ((r && r.error) || "ошибка запроса");
      return;
    }
    $("#modelList").innerHTML = r.models.map((m) => `<option value="${esc(m)}">`).join("");
    const cur = $("#cloudModel").value.trim();
    if (r.models.length && (!cur || !r.models.includes(cur))) {
      $("#cloudModel").value = r.models[0];
      saveCloud();
    }
    renderModelPick(r.models);
    const n = r.models.length;
    $("#modelHint").textContent = !n ? "Провайдер не вернул список моделей — впишите имя вручную."
      : n <= MODEL_PICKS ? `Доступно моделей: ${n}, подходящие для перевода — первыми.`
        : `Доступно моделей: ${n}. Здесь ${MODEL_PICKS} подходящих для перевода, остальные — начните вводить имя в поле.`;
  } catch (err) {
    $("#modelHint").textContent = "Не удалось получить список: " + (err && err.message ? err.message : err);
  } finally {
    btn.classList.remove("spin");
  }
}

// Модели провайдера кнопками: подсказки поля фильтруются по уже вписанному имени, и выбрав одну
// модель, остальные было не увидеть (LM Studio: «из четырёх моделей выбрать дало только две»)
const MODEL_PICKS = 12;

function renderModelPick(models) {
  const box = $("#modelPick");
  box.innerHTML = models.slice(0, MODEL_PICKS).map((m) =>
    `<button type="button" class="mpick" data-model="${esc(m)}">${esc(m)}</button>`).join("");
  box.classList.toggle("hidden", !models.length);
  markModelPick();
}

function markModelPick() {
  const cur = $("#cloudModel").value.trim();
  $$("#modelPick [data-model]").forEach((b) => b.classList.toggle("active", b.dataset.model === cur));
}

async function testCloud() {
  const out = $("#testResult");
  out.className = "test-result muted";
  out.textContent = "Проверяю…";
  try {
    await storeKey();
    const r = await api().test_cloud(S.provider, $("#cloudUrl").value.trim(), $("#cloudModel").value.trim(), $("#cloudKey").value.trim());
    out.className = "test-result " + (r && r.ok ? "ok" : "err");
    out.textContent = r && r.ok ? "Работает: «" + r.sample + "»" : ((r && r.error) || "Не удалось проверить подключение");
  } catch (err) {
    out.className = "test-result err";
    out.textContent = "Ошибка проверки: " + (err && err.message ? err.message : err);
  }
}

/* ---------------- запуск ---------------- */

function ruLineWord(n) {
  const n10 = n % 10, n100 = n % 100;
  if (n10 === 1 && n100 !== 11) return "строка";
  if (n10 >= 2 && n10 <= 4 && (n100 < 12 || n100 > 14)) return "строки";
  return "строк";
}

function primaryStartLabel() {
  if (!S.game) return "Выберите игру";
  const c = S.projectCounts;
  if (c && c.all > 0 && c.pending > 0) {
    const action = c.done > 0 ? "Продолжить перевод" : "Начать перевод";
    return `${action} · ${c.pending.toLocaleString("ru-RU")} ${ruLineWord(c.pending)}`;
  }
  return "Начать перевод";
}

function updateRunState() {
  const ready = !!S.game && !S.busy && !S.inQueue;
  let hint = "Выберите папку с игрой.";
  let can = ready;
  if (S.game) {
    if (S.mode === "cloud") {
      const p = provider();
      const hasKey = S.init.saved_keys[S.provider] || $("#cloudKey").value.trim();
      if (p && p.needs_key && !hasKey) { hint = "Укажите API-ключ провайдера."; can = false; }
      else if (!$("#cloudModel").value.trim()) { hint = "Укажите модель."; can = false; }
      else hint = `Перевод через ${p ? p.title : "API"}, модель ${$("#cloudModel").value.trim()}.`;
    } else if (S.mode === "local") {
      const p = S.init.presets.find((x) => x.id === S.preset);
      hint = S.init.settings.local_custom_model ? "Перевод своей моделью GGUF на этом ПК."
        : p ? `Перевод нейросетью ${p.title.split(" —")[0]} на этом ПК` + (p.installed ? "." : ` — модель скачается автоматически (${p.size_gb.toFixed(1)} ГБ).`)
          : "Выберите модель.";
    } else {
      hint = "Машинный перевод офлайн" + (S.init.machine.installed ? "." : ` — модель скачается автоматически (~${S.init.machine.download_mb} МБ).`);
    }
    if (S.game.russified && S.game.intact === false) hint += " Игра обновилась — перевод поставится заново, готовые строки возьмутся из памяти.";
    else if (S.game.russified) hint += " Игра уже русифицирована — перевод будет обновлён.";
  }
  $("#runHint").textContent = hint;
  $("#startBtn").disabled = !can;
  $("#previewBtn").disabled = !can || S.busy;
  $("#restoreBtn").disabled = !(S.game && S.game.russified) || S.busy;
  const hasTrans = !!(S.game && (S.game.russified || S.game.total || S.game.intact === false));
  const extractBtn = $("#quickExtractTextBtn");
  if (extractBtn) extractBtn.disabled = !S.game || S.running || S.busy;
  if ($("#retranslateBtn")) $("#retranslateBtn").disabled = !can || !hasTrans || S.busy;
  if ($("#deleteTranslationBtn")) $("#deleteTranslationBtn").disabled = !hasTrans || S.busy;
  const exp = $("#exportBtn");
  exp.disabled = !(S.game && S.game.can_export) || S.busy;
  exp.title = S.game && !S.game.can_export && S.game.export_reason ? S.game.export_reason
    : "Архив с установщиком — отправьте другу";

  // Studio badge and button updates
  const stBadge = $("#studioGameStatus");
  if (stBadge) {
    if (!S.game) {
      stBadge.textContent = "Не выбрана";
      stBadge.className = "studio-card-badge";
    } else if (S.game.russified) {
      stBadge.textContent = "Русифицирована";
      stBadge.className = "studio-card-badge ok";
    } else if (S.projectCounts && S.projectCounts.done > 0) {
      stBadge.textContent = "Продолжить перевод";
      stBadge.className = "studio-card-badge warn";
    } else if (can) {
      stBadge.textContent = "Готова к запуску";
      stBadge.className = "studio-card-badge ok";
    } else {
      stBadge.textContent = "Настройка";
      stBadge.className = "studio-card-badge warn";
    }
  }
  const startBtnTxt = $("#startBtnText");
  const startBtn = $("#startBtn");
  if (startBtn) {
    if (S.running) {
      startBtn.disabled = false;
      startBtn.classList.add("running");
      if (startBtnTxt) startBtnTxt.textContent = "■ Остановить";
    } else {
      startBtn.disabled = !can;
      startBtn.classList.remove("running");
      if (startBtnTxt) {
        startBtnTxt.textContent = primaryStartLabel();
      }
    }
  }
}

/* Пробный перевод: 20 строк из разных мест игры в динамическом окне Kotodama Studio */
async function openPreview(round) {
  if (!S.game) return;
  await storeKey();
  S.pvRound = round;

  // Динамический режим Studio: скрываем старое модальное окно
  const oldModal = $("#previewModal");
  if (oldModal) oldModal.classList.add("hidden");

  // Активируем верхнюю панель управления пробным переводом в Studio
  const pvBar = $("#studioPreviewBar");
  if (pvBar) pvBar.classList.remove("hidden");
  const pvDesc = $("#studioPreviewDesc");
  if (pvDesc) pvDesc.textContent = `Поиск текста и выборка 20 строк из игры «${S.game.name}»...`;

  const againBtn = $("#studioPvAgainBtn");
  const goBtn = $("#studioPvGoBtn");
  const stopViewBtn = $("#studioPvStopBtn");
  if (againBtn) againBtn.disabled = true;
  if (goBtn) goBtn.disabled = true;
  if (stopViewBtn) {
    stopViewBtn.classList.remove("hidden");
    stopViewBtn.disabled = false;
  }

  // Очищаем стрим Studio и выводим статусную строку запуска
  const stream = $("#studioStream");
  if (stream) stream.innerHTML = "";
  studioStreamSeq = 1;

  const modeTitle = { machine: "машинный перевод", local: "нейросеть на ПК", cloud: "облачная нейросеть" }[S.mode];
  addStudioStreamRow({
    id: "#0001",
    speaker: "Система",
    isSystem: true,
    source: `Запуск пробного перевода «${S.game.name}» (${S.game.engine})...`,
    translation: `Извлечение и перевод 20 контрольных строк (${modeTitle})...`,
    status: "В работе",
    isLive: true
  });

  // Активируем нижнюю панель телеметрии
  S.pvStart = Date.now();
  $$(".js-progress-pct").forEach(el => el.textContent = "0%");
  $$(".js-progress-fill").forEach(el => setProgressFillWidth(el, 0));
  const linesEl = $("#progressLines");
  if (linesEl) linesEl.textContent = "0 / 20 пробных строк";
  const spdEl = $("#studioSpeedStat");
  if (spdEl) spdEl.textContent = "Подготовка…";
  const etaEl = $("#studioEtaStat");
  if (etaEl) etaEl.textContent = "Оценка…";

  setKitsuMsg("Запускаю пробный перевод 20 строк! Поток строк отображается прямо в окне Studio. ✨");

  const opts = {
    game_dir: S.game.path, mode: S.mode, local_model: S.preset || "", local_gpu: $("#useGpu").checked,
    cloud_provider: S.provider, cloud_base_url: $("#cloudUrl").value.trim(), cloud_model: $("#cloudModel").value.trim(),
    api_key: $("#cloudKey").value.trim(), round, styles: S.styles || [],
  };
  let r;
  try {
    r = await api().preview(opts);
  } catch (err) {
    if (pvDesc) pvDesc.textContent = "Ошибка: " + String(err);
    if (againBtn) againBtn.disabled = false;
    if (goBtn) goBtn.disabled = false;
    if (stopViewBtn) stopViewBtn.classList.add("hidden");
    toast("Ошибка пробного перевода: " + String(err), true);
    return;
  }
  if (!r || !r.ok) {
    if (pvDesc) pvDesc.textContent = "Ошибка: " + r.error;
    if (againBtn) againBtn.disabled = false;
    if (goBtn) goBtn.disabled = false;
    if (stopViewBtn) stopViewBtn.classList.add("hidden");
    toast(r.error, true);
    addStudioStreamRow({
      id: "#" + String(studioStreamSeq++).padStart(4, "0"),
      speaker: "Система",
      isSystem: true,
      source: "Ошибка пробного перевода",
      translation: r.error,
      status: "Ошибка"
    });
    return;
  }
  S.busy = true;
  updateRunState();
}

const lowerFirst = (s) => (s || "").replace(/^./, (c) => c.toLowerCase());

function onPreviewDone(ev) {
  S.busy = false;
  updateRunState();

  const againBtn = $("#studioPvAgainBtn");
  const goBtn = $("#studioPvGoBtn");
  const stopViewBtn = $("#studioPvStopBtn");
  if (againBtn) againBtn.disabled = false;
  if (goBtn) goBtn.disabled = false;
  if (stopViewBtn) {
    stopViewBtn.classList.add("hidden");
    stopViewBtn.disabled = false;
  }

  const pvDesc = $("#studioPreviewDesc");

  if (!ev.ok) {
    if (pvDesc) pvDesc.textContent = "Ошибка: " + (ev.error || "Не удалось перевести пробные строки");
    toast(ev.error || "Ошибка пробного перевода", true);
    addStudioStreamRow({
      id: "#" + String(studioStreamSeq++).padStart(4, "0"),
      speaker: "Система",
      isSystem: true,
      source: "Ошибка",
      translation: ev.error || "Произошла ошибка при обработке.",
      status: "Ошибка"
    });
    return;
  }

  const count = ev.pairs ? ev.pairs.length : 0;
  if (pvDesc) {
    pvDesc.textContent = `Готово! 20 контрольных строк успешно переведены. Оцените стиль и качество в таблице ниже.`;
  }

  // Динамически наполняем стрим Studio всеми 20 строками с правильными колонками и бейджами
  const stream = $("#studioStream");
  if (stream) {
    stream.innerHTML = "";
    studioStreamSeq = 1;

    (ev.pairs || []).forEach((p, idx) => {
      const num = "#" + (idx + 1).toString().padStart(4, "0");
      let spk = p.speaker;
      if (!spk) {
        const srcLower = (p.source || "").toLowerCase();
        if (srcLower.length < 24 && !srcLower.includes(".")) {
          spk = "Интерфейс";
        } else if (srcLower.startsWith("go ") || srcLower.startsWith("choose ") || srcLower.startsWith("look ")) {
          spk = "Выбор";
        } else {
          spk = (idx % 2 === 0 ? "Диалог" : "Персонаж");
        }
      }
      const ok = !!p.translation;
      addStudioStreamRow({
        id: num,
        speaker: spk,
        source: p.source || "",
        translation: p.translation || p.problem || "—",
        status: ok ? "Одобрено" : "Ошибка",
        isLive: false
      }, false);
    });
    stream.scrollTop = 0;
  }

  // Обновляем нижнюю телеметрию реальным замером
  $$(".js-progress-pct").forEach(el => el.textContent = "100%");
  $$(".js-progress-fill").forEach(el => setProgressFillWidth(el, 100));
  const linesEl = $("#progressLines");
  if (linesEl) linesEl.textContent = `${count} / ${count} пробных строк`;
  const pvSec = S.pvStart ? Math.max(0.5, (Date.now() - S.pvStart) / 1000) : 0;
  const pvChars = (ev.pairs || []).reduce((acc, p) => acc + ((p.translation || "").length), 0);
  const realTokSec = pvSec > 0 ? Math.max(1, Math.round((pvChars / 3.2) / pvSec)) : 0;
  const spdEl = $("#studioSpeedStat");
  if (spdEl) spdEl.textContent = realTokSec > 0 ? `${realTokSec} ток/с` : "Готово";
  const etaEl = $("#studioEtaStat");
  if (etaEl) etaEl.textContent = pvSec > 0 ? `Готово (${pvSec.toFixed(1)} с)` : "Готово";

  setKitsuMsg(`Пробный перевод ${count} строк выполнен! Оцените качество в таблице Studio. Если всё отлично — нажимайте «Начать перевод»! ✨`);
}

function buildBaseRunOpts() {
  return {
    game_dir: S.game ? S.game.path : "",
    mode: S.mode,
    local_model: S.preset || "",
    local_gpu: $("#useGpu").checked,
    cloud_provider: S.provider,
    cloud_base_url: $("#cloudUrl").value.trim(),
    cloud_model: $("#cloudModel").value.trim(),
    api_key: $("#cloudKey").value.trim(),
    auto_font: (S.styles || []).includes("font"),
    styles: S.styles || [],
    backup_saves: $("#setSaveBackup") ? $("#setSaveBackup").checked : true,
    install_urm: $("#setInstallUrm") ? $("#setInstallUrm").checked : true,
  };
}

function handleStartBtnClick() {
  if (S.running) {
    start();
    return;
  }
  if (!S.game) return;
  openStartActionModal();
}

async function extractProjectTextOnly() {
  if (!S.game) return toast("Сначала выберите игру.", true);
  if (S.running || S.busy) return toast("Дождитесь завершения текущей задачи.", true);
  const path = S.game.path;
  const btn = $("#quickExtractTextBtn");
  const oldHtml = btn ? btn.innerHTML : "";
  S.busy = true;
  if (btn) {
    btn.innerHTML = `${icon("refresh")}<span>Извлекаю…</span>`;
    btn.disabled = true;
  }
  updateRunState();
  setKitsuMsg("Извлекаю текст игры для перевода…", false);
  try {
    const r = await api().extract_project(path);
    if (!r || !r.ok) throw new Error((r && r.error) || "Не удалось извлечь текст");
    if (S.game && samePath(S.game.path, path)) {
      const detected = await detectGame(path, true);
      if (!detected || !S.game || !samePath(S.game.path, path)) return;
      await loadProjectProgress(path);
      if ($("#page-editor").classList.contains("active") && typeof loadStringEditor === "function") {
        await loadStringEditor();
      }
    }
    const message = `Текст извлечён: ${Number(r.total || 0).toLocaleString("ru-RU")} строк · ${Number(r.pending || 0).toLocaleString("ru-RU")} ждут перевода.`;
    toast(message);
    setKitsuMsg(message, false);
    log("Извлечение текста: " + message);
  } catch (err) {
    toast("Не удалось извлечь текст: " + (err && err.message ? err.message : String(err)), true);
  } finally {
    S.busy = false;
    if (btn) {
      btn.innerHTML = oldHtml;
      btn.disabled = false;
      paintIcons(btn);
    }
    updateRunState();
  }
}

async function openStartActionModal() {
  if (!S.game || S.running) return;
  const modal = $("#startActionModal");
  const titleEl = $("#startActionTitle");
  const subEl = $("#startActionSub");
  const statsEl = $("#startActionStats");
  const listEl = $("#startActionList");
  if (!modal || !listEl) return start();

  if (titleEl) titleEl.textContent = "Начать перевод";
  if (subEl) subEl.textContent = `${S.game.name} · ${S.game.engine || "Игра"}`;
  if (statsEl) {
    statsEl.classList.add("hidden");
    statsEl.innerHTML = "";
  }
  listEl.innerHTML = `<div class="muted small" style="padding:12px 4px;">Проверка состояния проекта и параметров…</div>`;
  modal.classList.remove("hidden");

  const pvRaw = await api().refresh_preview(buildBaseRunOpts())
    .catch((err) => ({ ok: false, error: String(err) }));
  if (!pvRaw || !pvRaw.ok) {
    if (titleEl) titleEl.textContent = "Не удалось проверить проект";
    if (statsEl) statsEl.classList.add("hidden");
    listEl.innerHTML = `
      <div class="muted small" style="padding:12px 4px;line-height:1.5;">
        Не удалось проверить состояние проекта: ${esc((pvRaw && pvRaw.error) || "неизвестная ошибка")}.<br>
        Действия не показаны, чтобы не запускать перевод по устаревшим данным.
      </div>
      <div class="row gap" style="padding:8px 4px 4px;">
        <button type="button" class="btn primary" id="startActionRetryBtn">Повторить проверку</button>
        <button type="button" class="btn ghost" id="startActionCloseBtn">Закрыть</button>
      </div>`;
    const retryBtn = $("#startActionRetryBtn");
    if (retryBtn) retryBtn.addEventListener("click", () => openStartActionModal());
    const closeBtn = $("#startActionCloseBtn");
    if (closeBtn) closeBtn.addEventListener("click", () => modal.classList.add("hidden"));
    return;
  }
  const pv = pvRaw;

  if (statsEl && pv.has_project) {
    statsEl.classList.remove("hidden");
    const chips = [
      `<span class="chip">Всего: ${Number(pv.total || 0).toLocaleString("ru-RU")}</span>`,
      `<span class="chip accent">Переведено: ${Number(pv.translated || 0).toLocaleString("ru-RU")}</span>`,
    ];
    if (pv.pending_only > 0) {
      chips.push(`<span class="chip">Новых / неперев.: ${Number(pv.pending_only).toLocaleString("ru-RU")}</span>`);
    }
    if (pv.manual_preserved > 0) {
      chips.push(`<span class="chip">Ручных правок: ${Number(pv.manual_preserved).toLocaleString("ru-RU")}</span>`);
    }
    statsEl.innerHTML = chips.join("");
  }

  const actions = [];
  if (!pv.has_project) {
    actions.push({
      id: "fresh_first",
      title: "Перевести игру",
      badge: pv.total > 0 ? `${Number(pv.total).toLocaleString("ru-RU")} строк` : "Весь текст",
      badgeClass: "accent",
      recommended: true,
      desc: "Извлечь весь переводимый текст, перевести выбранной моделью и установить русификатор в игру.",
      run: () => start({ reuse: false }),
    });
    actions.push({
      id: "preview",
      title: "Пробный перевод (20 строк)",
      badge: "Предпросмотр",
      badgeClass: "",
      desc: "Оценить качество перевода, полов персонажей и выбранного стиля без изменения файлов игры.",
      run: () => openPreview(0),
    });
    actions.push({
      id: "extract_only",
      title: "Только извлечь текст",
      badge: "Без перевода",
      badgeClass: "",
      desc: "Создать проект перевода и показать строки в редакторе, не запуская нейросеть и не изменяя файлы игры.",
      run: () => extractProjectTextOnly(),
    });
  } else {
    const recContinue = pv.pending_only > 0 && pv.stale_changed === 0;
    const recRefresh = pv.stale_changed > 0;
    actions.push({
      id: "continue",
      title: pv.pending_only > 0 ? "Продолжить / доперевести новые" : "Применить готовый перевод",
      badge: pv.pending_only > 0 ? `${Number(pv.pending_only).toLocaleString("ru-RU")} строк` : "Готово",
      badgeClass: pv.pending_only > 0 ? "accent" : "ok",
      recommended: recContinue,
      desc: pv.pending_only > 0
        ? "Переведёт только оставшиеся или новые строки, не затрагивая уже готовый перевод."
        : "Все строки уже переведены — повторно внедрит перевод и шрифт в игру без запуска нейросети.",
      run: () => start({ reuse: true }),
    });
    actions.push({
      id: "refresh_changed",
      title: "Обновить с новыми параметрами",
      badge: pv.stale_changed > 0 ? `${Number(pv.stale_changed).toLocaleString("ru-RU")} строк` : "Актуально",
      badgeClass: pv.stale_changed > 0 ? "accent" : "ok",
      recommended: recRefresh,
      desc: "Обновит только строки с изменившимися параметрами (модель, стиль, 18+, пол персонажей, глоссарий). Сохраняет прогресс по батчам — при остановке продолжит с места паузы. Ручные правки сохраняются.",
      run: () => {
        if (!pv.stale_changed && !pv.pending_only) {
          toast("Все строки уже соответствуют текущим настройкам — обновление не требуется.");
          return;
        }
        start({ reuse: true, refresh_mode: "changed" });
      },
    });
    actions.push({
      id: "refresh_dc",
      title: "Обновить только диалоги и выборы",
      badge: pv.stale_dialogue_choice > 0 ? `${Number(pv.stale_dialogue_choice).toLocaleString("ru-RU")} строк` : "Актуально",
      badgeClass: pv.stale_dialogue_choice > 0 ? "accent" : "ok",
      desc: "Умное обновление по контрольным точкам без повторного перевода кнопок и интерфейса (UI). Ручные правки сохраняются.",
      run: () => {
        if (!pv.stale_dialogue_choice && !pv.pending_only) {
          toast("Все диалоги и выборы уже соответствуют текущим настройкам.");
          return;
        }
        start({ reuse: true, refresh_mode: "dialogue_choice" });
      },
    });
    actions.push({
      id: "preview",
      title: "Пробный перевод (20 строк)",
      badge: "Предпросмотр",
      badgeClass: "",
      desc: "Проверить текущие параметры модели, стиля и полов персонажей на 20 строках без записи в игру.",
      run: () => openPreview(0),
    });
    actions.push({
      id: "fresh",
      title: "Перевести с нуля (полный сброс)",
      badge: "Сброс",
      badgeClass: "danger",
      danger: true,
      desc: "Полностью игнорировать прежний перевод и кэш памяти переводов (TM) — перевести все строки заново.",
      run: () => {
        if (pv.translated > 0) {
          confirmBox(
            "Перевести всю игру с нуля?",
            `Будет заново переведено ${Number(pv.total || pv.translated).toLocaleString("ru-RU")} строк (включая старые и ручные в текущем проекте). Продолжить?`,
            () => start({ reuse: false, force_fresh: true })
          );
        } else {
          start({ reuse: false, force_fresh: true });
        }
      },
    });
  }

  listEl.innerHTML = actions.map((a, idx) => `
    <button type="button" class="start-action-card ${a.recommended ? "recommended" : ""} ${a.danger ? "danger" : ""}" data-act-idx="${idx}">
      <div class="start-action-head">
        <span class="start-action-title">${esc(a.title)}</span>
        <span class="start-action-badge ${a.badgeClass}">${esc(a.badge)}</span>
      </div>
      <div class="start-action-desc">${esc(a.desc)}</div>
    </button>
  `).join("");

  listEl.querySelectorAll(".start-action-card").forEach((btn) => {
    btn.addEventListener("click", () => {
      const act = actions[+btn.dataset.actIdx];
      modal.classList.add("hidden");
      if (act && act.run) act.run();
    });
  });
}

async function start(extraOpts = null, expectedPath = null) {
  const safeExtra = (extraOpts && typeof extraOpts === "object" && !(extraOpts instanceof Event)) ? extraOpts : null;
  const wantedPath = expectedPath || (S.game && S.game.path) || "";
  const targetSelected = () => !!wantedPath && !!S.game && samePath(S.game.path, wantedPath);
  if (!targetSelected()) {
    S.reuseNext = false;
    S.forceFreshNext = false;
    return false;
  }
  if (S.running && !safeExtra) {
    api().cancel_task();
    const startBtnTxt = $("#startBtnText");
    if (startBtnTxt) startBtnTxt.textContent = "Останавливаю…";
    const startBtn = $("#startBtn");
    if (startBtn) startBtn.disabled = true;
    return;
  }
  if (!S.game) return;
  await storeKey();
  if (!targetSelected()) {
    S.reuseNext = false;
    S.forceFreshNext = false;
    return false;
  }
  const opts = {
    ...buildBaseRunOpts(),
    reuse: !!(S.game.russified && S.game.intact === false) || !!S.reuseNext,
    force_fresh: !!S.forceFreshNext,
    ...(safeExtra || {}),
  };
  opts.game_dir = wantedPath;
  S.reuseNext = false;
  S.forceFreshNext = false;
  if (!opts.reuse && !opts.force_fresh && !opts.target_ids && !opts.refresh_mode) {
    // игра уже переводилась другим способом или моделью — не стирать переведённое молча
    const pc = await api().progress_check(opts);
    if (pc && pc.ask) {
      const pick = await choiceBox("У этой игры уже есть перевод",
        `Переведено ${pc.done} из ${pc.total} строк, способ — ${pc.old}. Сейчас выбран другой: ${pc.new}. ` +
        "«Продолжить» — готовые строки останутся, новым способом переведутся только оставшиеся. " +
        "«Перевести всё заново» — весь текст переведётся заново без памяти.",
        "Перевести всё заново", "Продолжить");
      if (!pick) return;
      opts.reuse = pick === "main";
      opts.force_fresh = pick === "alt";
    }
  }
  // The user may have switched games while the confirmation/warning was open.
  if (!targetSelected()) return false;
  setKitsuMsg("Колдую над свитками... Задействую нейросеть Kotodama!");
  const r = await api().start(opts);
  if (!r || !r.ok) return toast((r && r.error) || "Не удалось запустить русификацию", true);
  S.running = true;
  S.inRun = true;
  S.busy = true;
  S.lastRunOk = null;
  S.lastRunCancelled = false;
  S.stage = null;
  $("#runGame").textContent = S.game.name;
  const modeTitle = { machine: "машинный перевод", local: "нейросеть на ПК", cloud: "облачная нейросеть" }[S.mode];
  $("#runSub").textContent = `${S.game.engine} · ${modeTitle}`;
  $("#stepper").innerHTML = STAGES.map(([id, t]) => `<li data-stage="${id}"><span class="s"></span><span class="t">${t}</span></li>`).join("");
  $("#log").innerHTML = "";
  $("#resultCard").classList.add("hidden");
  $("#progressCard").classList.remove("hidden");
  $("#runFoot").classList.remove("hidden");
  $("#stopBtn").disabled = false;
  setProgress(null, "Запуск…", "");

  // Обновляем состояние Kotodama Studio (остаёмся на #page-main)
  const pvBar = $("#studioPreviewBar");
  if (pvBar) pvBar.classList.add("hidden");
  const resBanner = $("#studioResultBanner");
  if (resBanner) resBanner.classList.add("hidden");
  const runBar = $("#studioRunBar");
  if (runBar) runBar.classList.remove("hidden");
  if ($("#studioStageBadge")) $("#studioStageBadge").textContent = "Запуск";
  if ($("#studioStageMsg")) {
    $("#studioStageMsg").textContent = opts.target_ids
      ? `Точечный доперевод ${opts.target_ids.length} строк…`
      : opts.refresh_mode === "dialogue_choice"
        ? "Умное обновление диалогов и выборов (по контрольным точкам)…"
        : opts.refresh_mode === "changed"
          ? "Умное обновление перевода (только изменённые параметры)…"
          : "Подготовка конвейера Kotodama…";
  }
  if ($("#studioCacheStat")) $("#studioCacheStat").textContent = "0";
  if ($("#studioErrStat")) $("#studioErrStat").textContent = "0";
  if ($("#studioStopBtn")) $("#studioStopBtn").disabled = false;
  updateRunState();
  const box = $("#studioStream");
  if (box) box.innerHTML = "";
  studioStreamSeq = 1;
  addStudioStreamRow({
    id: "#0001",
    speaker: "Система",
    isSystem: true,
    source: opts.target_ids
      ? `Точечный AI-доперевод выбранных строк (${opts.target_ids.length}) для «${S.game.name}»...`
      : opts.refresh_mode === "dialogue_choice"
        ? `Обновление диалогов и выборов для «${S.game.name}» (UI и ручные правки сохраняются)...`
        : opts.refresh_mode === "changed"
          ? `Умное обновление перевода для «${S.game.name}» (только с изменившимися параметрами)...`
          : `Запуск локализации «${S.game.name}» (${S.game.engine})...`,
    translation: `Подготовка конвейера Kotodama (${modeTitle})...`,
    status: "Подготовка",
    isLive: true
  });
  if ($("#studioSpeedStat")) $("#studioSpeedStat").textContent = "Загрузка…";
  if ($("#studioEtaStat")) $("#studioEtaStat").textContent = "Расчёт…";
  $$(".js-progress-pct").forEach(el => el.textContent = "0%");
  $$(".js-progress-fill").forEach(el => setProgressFillWidth(el, 0));
  const tot = S.game.total || (S.game.progress && S.game.progress.total) || 0;
  if ($("#progressLines")) $("#progressLines").textContent = `0 / ${tot.toLocaleString("ru-RU")} строк`;

  window.translationTracker = {
    active: true,
    startTime: Date.now(),
    startDone: 0,
    lastDone: 0,
    lastTime: Date.now(),
    totalLines: tot || 0,
    speeds: [],
    tokensPerLine: 24,
    liveTokens: 0
  };
}

function setProgressFillWidth(fill, pct) {
  fill.style.width = pct + "%";
  const bar = fill.parentElement;
  if (bar && bar.getAttribute("role") === "progressbar") {
    bar.setAttribute("aria-valuenow", String(Math.round(pct)));
  }
}

function setProgress(fraction, title, msg) {
  if (title != null && $("#progressTitle")) $("#progressTitle").textContent = title;
  if (msg != null && $("#progressMsg")) $("#progressMsg").textContent = msg;
  $$(".js-progress-fill").forEach((fill) => {
    const bar = fill.parentElement;
    if (fraction == null) {
      if (bar) bar.classList.add("indeterminate");
    } else {
      if (bar) bar.classList.remove("indeterminate");
      const pct = Math.max(0, Math.min(100, fraction * 100));
      setProgressFillWidth(fill, pct);
    }
  });
  $$(".js-progress-pct").forEach((pctEl) => {
    if (fraction == null) {
      pctEl.textContent = "";
    } else {
      const pct = Math.max(0, Math.min(100, fraction * 100));
      pctEl.textContent = Math.floor(pct) + "%";
    }
  });
  if (fraction != null) {
    const tot = (window.translationTracker && window.translationTracker.totalLines) || (S.game && (S.game.total || (S.game.progress && S.game.progress.total))) || 0;
    if (tot > 0) {
      const calcDone = Math.min(tot, Math.round(fraction * tot));
      const progLines = $("#progressLines");
      if (progLines) {
        progLines.textContent = `${calcDone.toLocaleString("ru-RU")} / ${tot.toLocaleString("ru-RU")} строк`;
      }
    }
  }
}

function log(msg, cls = "") {
  const box = $("#log");
  const line = document.createElement("div");
  if (cls) line.className = cls;
  const t = new Date().toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  line.textContent = `${t}  ${msg}`;
  box.appendChild(line);
  box.scrollTop = box.scrollHeight;
}

function markStage(id, state) {
  $$("#stepper li").forEach((li) => {
    const idx = STAGES.findIndex((s) => s[0] === li.dataset.stage);
    const cur = STAGES.findIndex((s) => s[0] === id);
    li.classList.remove("active", "done", "fail");
    if (idx < cur) li.classList.add("done");
    else if (idx === cur) li.classList.add(state);
  });
}

/* ---------------- события Python ---------------- */

window.onBackendEvent = (ev) => {
  switch (ev.type) {
    case "stage": {
      S.stage = ev.id;
      markStage(ev.id, "active");
      setProgress(null, ev.title, "");
      const stMeta = STAGES.find((s) => s[0] === ev.id);
      if ($("#studioStageBadge")) $("#studioStageBadge").textContent = stMeta ? stMeta[1] : (ev.title || "Этап");
      if ($("#studioStageMsg")) $("#studioStageMsg").textContent = ev.title || "Выполняется…";
      log(ev.title, "s");
      addStudioStreamRow({
        id: "#" + String(studioStreamSeq++).padStart(4, "0"),
        speaker: "Система",
        isSystem: true,
        source: "Этап: " + ev.title,
        translation: "Выполняется этап конвейера: " + ev.title,
        status: "В работе",
        isLive: true
      });
      if (ev.id === "translate" || (ev.title && ev.title.toLowerCase().includes("перевод"))) {
        const spd = $("#studioSpeedStat");
        if (spd && (spd.textContent === "Загрузка…" || spd.textContent === "Ожидание")) {
          spd.textContent = "Замер…";
        }
      }
      break;
    }
    case "progress": {
      const done = ev.done != null ? ev.done : 0;
      const total = ev.total != null ? ev.total : 0;
      const f = total ? (done / total) : (ev.fraction != null ? ev.fraction : 1);
      setProgress(f, "Перевод", ev.message);
      if (ev.message && $("#studioStageMsg")) $("#studioStageMsg").textContent = ev.message;
      if (ev.memory != null && $("#studioCacheStat")) $("#studioCacheStat").textContent = ev.memory.toLocaleString("ru-RU");
      if (ev.failed != null && $("#studioErrStat")) $("#studioErrStat").textContent = ev.failed.toLocaleString("ru-RU");
      const pct = Math.min(100, Math.max(0, Math.floor(f * 100)));
      $$(".js-progress-pct").forEach(el => el.textContent = pct + "%");
      $$(".js-progress-fill").forEach(el => setProgressFillWidth(el, pct));
      if (ev.done != null && ev.total != null) {
        const progLines = $("#progressLines");
        if (progLines) progLines.textContent = `${done.toLocaleString("ru-RU")} / ${total.toLocaleString("ru-RU")} строк`;
      }

      // Live real speed and ETA computation (without fake clamps)
      const tr = window.translationTracker;
      const now = Date.now();
      if (tr && tr.active) {
        if (!tr.startDone && done > 0) {
          tr.startDone = done;
          tr.startTime = now;
          tr.lastDone = done;
          tr.lastTime = now;
        }

        const elapsedTotal = (now - tr.startTime) / 1000;
        const deltaDone = done - tr.lastDone;
        const deltaTime = (now - tr.lastTime) / 1000;

        let currentSpeed = 0;
        if (deltaTime >= 0.7 && deltaDone > 0) {
          const instantTokSec = (deltaDone * tr.tokensPerLine) / deltaTime;
          tr.speeds.push(instantTokSec);
          if (tr.speeds.length > 6) tr.speeds.shift();
          tr.lastDone = done;
          tr.lastTime = now;
        }

        if (tr.speeds.length > 0) {
          const avg = tr.speeds.reduce((a, b) => a + b, 0) / tr.speeds.length;
          currentSpeed = Math.round(avg);
        } else if (elapsedTotal > 1.2 && (done - tr.startDone) > 0) {
          const overallTokSec = ((done - tr.startDone) * tr.tokensPerLine) / elapsedTotal;
          currentSpeed = Math.round(overallTokSec);
        }

        const spd = $("#studioSpeedStat");
        if (ev.speed) {
          if (spd) spd.textContent = ev.speed;
        } else if (currentSpeed > 0) {
          if (spd) spd.textContent = `${currentSpeed.toLocaleString("ru-RU")} ток/с`;
        } else if (spd) {
          spd.textContent = "Замер…";
        }

        const eta = $("#studioEtaStat");
        if (ev.eta) {
          if (eta) eta.textContent = ev.eta;
        } else if (total > 0 && done >= total) {
          if (eta) eta.textContent = "0 с";
        } else if (currentSpeed > 0 && total > done) {
          const remainingTokens = (total - done) * tr.tokensPerLine;
          const etaSeconds = Math.max(1, Math.round(remainingTokens / currentSpeed));
          if (eta) {
            if (etaSeconds < 60) {
              eta.textContent = `${etaSeconds} с`;
            } else if (etaSeconds < 3600) {
              const m = Math.floor(etaSeconds / 60);
              const s = etaSeconds % 60;
              eta.textContent = `${m} мин ${s} с`;
            } else {
              const h = Math.floor(etaSeconds / 3600);
              const m = Math.floor((etaSeconds % 3600) / 60);
              eta.textContent = `${h} ч ${m} мин`;
            }
          }
        } else if (eta) {
          eta.textContent = "Расчёт…";
        }
      }
      break;
    }
    case "stream_batch": {
      if (ev.entries && Array.isArray(ev.entries)) {
        ev.entries.forEach(item => addStudioStreamRow(item));
        const tr = window.translationTracker;
        if (tr && tr.active) {
          const batchChars = ev.entries.reduce((sum, it) => sum + (it.translation ? it.translation.length : 0), 0);
          tr.liveTokens += Math.round(batchChars / 3.2);
        }
      }
      break;
    }
    case "status": {
      setProgress(ev.fraction == null ? null : ev.fraction, null, ev.message);
      break;
    }
    case "log": {
      log(ev.message, ev.level === "warning" ? "w" : ev.level === "error" ? "e" : "");
      break;
    }
    case "queue_changed": {
      S.inQueue = !!ev.running;
      S.busy = S.inQueue;
      S.running = S.inQueue;
      if (ev.queue) currentQueueData = ev.queue;
      loadQueue();
      updateQueueBadge();
      updateRunState();
      break;
    }
    case "queue_item_started": {
      if (ev.path) detectGame(ev.path, true).catch((err) => console.warn("Queue detect failed:", err));
      break;
    }
    case "queue_finished": {
      S.inQueue = false;
      S.running = false;
      S.inRun = false;
      S.busy = false;
      loadQueue();
      updateQueueBadge();
      updateRunState();
      if (ev.cancelled) toast("Очередь русификации остановлена");
      else if (ev.ok) toast("Очередь русификации завершена!");
      else toast("Очередь завершена с ошибками", true);
      if (ev.shutdown) {
        toast("ПК выключится через 60 секунд! Для отмены перезагрузите программу.");
        api().system_shutdown().catch((err) => console.warn("Shutdown failed:", err));
      }
      break;
    }
    case "run_finished": finishRun(ev); break;
    case "library_progress": if (S.lib.scanning) setLibStatus(ev.message, true); break;
    case "library": onLibrary(ev); break;
    case "game_status": onGameStatus(ev.game); break;
    case "import": onImportProgress(ev); break;
    case "import_done": onImportDone(ev); break;
    case "download": onDownload(ev); break;
    case "export": onExportProgress(ev); break;
    case "export_done": onExportDone(ev); break;
    case "coverage": onCoverageProgress(ev); break;
    case "coverage_done": onCoverageDone(ev); break;
    case "preview_status": {
      const pvDesc = $("#studioPreviewDesc");
      if (pvDesc) pvDesc.textContent = ev.message;
      const spdEl = $("#studioSpeedStat");
      if (spdEl && (spdEl.textContent === "Ожидание" || spdEl.textContent === "Загрузка…")) {
        spdEl.textContent = "В работе…";
      }
      break;
    }
    case "preview_done": onPreviewDone(ev); break;
    case "live_settings": showPage("live"); break;
    case "task_error": {
      S.busy = false;
      S.inRun = false;
      S.running = false;
      S.lastRunOk = false;
      S.lastRunCancelled = false;
      toast(ev.message, true);
      updateRunState();
      break;
    }
  }
};

function finishRun(ev) {
  if (window.translationTracker) window.translationTracker.active = false;
  S.busy = false;
  S.inRun = false;
  S.running = false;
  S.lastRunOk = !!ev.success;
  S.lastRunCancelled = !!ev.cancelled;
  const ok = ev.success;
  const errs = ev.errors || [];
  if (S.game && ev.injected) {
    S.game.russified = true;
    S.game.intact = true;
    S.game.live = !!ev.live;
  }
  if (ok) {
    markStage("__end__", "done");
    $$("#stepper li").forEach((li) => li.classList.add("done"));
    $$(".js-progress-pct").forEach(el => el.textContent = "100%");
    $$(".js-progress-fill").forEach(el => setProgressFillWidth(el, 100));
    const tot = (S.game && (S.game.total || (S.game.progress && S.game.progress.total))) || (ev.stats && ev.stats.translated) || 0;
    if ($("#progressLines") && tot > 0) {
      $("#progressLines").textContent = `${tot.toLocaleString("ru-RU")} / ${tot.toLocaleString("ru-RU")} строк`;
    }
    if ($("#studioSpeedStat")) $("#studioSpeedStat").textContent = "Завершено";
    if ($("#studioEtaStat")) $("#studioEtaStat").textContent = "0 с";
    addStudioStreamRow({
      id: "#" + String(studioStreamSeq++).padStart(4, "0"),
      speaker: "Система",
      isSystem: true,
      source: "Локализация успешно завершена!",
      translation: `Русифицировано строк: ${(ev.stats && ev.stats.translated) || (S.game && S.game.total) || ""}. Приятной игры!`,
      status: "Одобрено"
    });
    toast("Русификация игры завершена успешно!");
  } else if (S.stage) {
    markStage(S.stage, ev.cancelled ? "active" : "fail");
    if (ev.cancelled) {
      if ($("#studioSpeedStat")) $("#studioSpeedStat").textContent = "Остановлено";
      if ($("#studioEtaStat")) $("#studioEtaStat").textContent = "Пауза";
      addStudioStreamRow({
        id: "#" + String(studioStreamSeq++).padStart(4, "0"),
        speaker: "Система",
        isSystem: true,
        source: "Процесс локализации остановлен пользователем.",
        translation: "Прогресс сохранён. Можно продолжить в любое время.",
        status: "Пауза"
      });
      toast("Локализация остановлена");
    } else {
      if ($("#studioSpeedStat")) $("#studioSpeedStat").textContent = "Ошибка";
      addStudioStreamRow({
        id: "#" + String(studioStreamSeq++).padStart(4, "0"),
        speaker: "Система",
        isSystem: true,
        source: "Ошибка в процессе локализации",
        translation: (errs[0] || "Произошла ошибка при обработке."),
        status: "Ошибка"
      });
    }
  }
  $$("#stepper li.active").forEach((li) => li.classList.remove("active"));
  $("#progressCard").classList.add("hidden");
  $("#runFoot").classList.add("hidden");
  const card = $("#resultCard");
  card.classList.remove("hidden");
  const st = ev.stats || {};
  let kind = ok ? (st.failed ? "warn" : "ok") : ev.cancelled ? "warn" : "err";
  const num = (v) => (v ?? 0).toLocaleString("ru-RU");

  // Inline Studio completion banner (#page-main)
  const runBar = $("#studioRunBar");
  if (runBar) runBar.classList.add("hidden");
  const resBanner = $("#studioResultBanner");
  if (resBanner) {
    resBanner.className = "studio-result-banner" + (kind === "ok" ? "" : " " + kind);
    const rIco = $("#studioResIco");
    if (rIco) {
      rIco.className = "studio-res-ico " + kind;
      rIco.innerHTML = icon(kind === "ok" ? "check-circle" : kind === "warn" ? "alert" : "x-circle");
    }
    if ($("#studioResTitle")) $("#studioResTitle").textContent = ok ? "Игра русифицирована!" : ev.cancelled ? "Перевод остановлен" : "Ошибка локализации";
    if ($("#studioResSub")) {
      $("#studioResSub").textContent = ok
        ? "Файлы игры обновлены. Можно запускать игру или открыть «Редактор строк»."
        : ev.cancelled ? "Прогресс сохранён — при следующем запуске перевод продолжится с того же места."
          : (errs[0] || "Игра не изменена. Подробности можно посмотреть в журнале.");
    }
    if ($("#studioResStats")) {
      $("#studioResStats").innerHTML = st.total ? [
        ["Всего", st.total], ["Готово", st.translated], ["Кэш", st.memory || 0], ["Ошибок", st.failed || 0]
      ].map(([t, v]) => `<span class="studio-res-chip">${t}:<b>${esc(num(v))}</b></span>`).join("") : "";
    }
    if ($("#studioResRestore")) $("#studioResRestore").classList.toggle("hidden", !ev.injected);
    if ($("#studioResExport")) $("#studioResExport").classList.toggle("hidden", !ok);
    if ($("#studioResUntranslated")) {
      const fCnt = st.failed || 0;
      $("#studioResUntranslated").classList.toggle("hidden", fCnt <= 0);
      if ($("#studioResUntransCount")) $("#studioResUntransCount").textContent = fCnt;
    }
  }

  $("#resultIco").className = "result-ico " + kind;
  $("#resultIco").innerHTML = icon(kind === "ok" ? "check-circle" : kind === "warn" ? "alert" : "x-circle");
  $("#resultTitle").textContent = ok ? "Игра русифицирована!" : ev.cancelled ? "Остановлено" : "Не получилось";
  $("#resultText").textContent = ok
    ? "Запускайте игру. Если что-то не так — откат вернёт всё как было."
    : ev.cancelled ? "Прогресс перевода сохранён — при следующем запуске продолжим с того же места."
      : "Игра не изменена. Подробности ниже и в журнале.";
  $("#resultStats").innerHTML = st.total ? [
    ["Строк найдено", st.total], ["Слов", st.words], ["Переведено", st.translated], ["Из памяти", st.memory || 0],
    ["Не переведено", st.failed],
  ].filter(([t, v]) => t !== "Слов" || v).map(([t, v]) => `<div class="stat"><b>${esc(num(v))}</b><span>${t}</span></div>`).join("") : "";
  const msgs = [
    ...(ev.found ? [["n", "search", "Найдено: " + lowerFirst(ev.found)]] : []),
    ...errs.map((m) => ["e", "x-circle", m]),
    ...(ev.instructions || []).map((m) => ["n", "info", m]),
    ...(ev.warnings || []).slice(0, 12).map((m) => ["w", "alert", m]),
  ];
  $("#resultMsgs").innerHTML = msgs.map(([c, i, m]) => `<div class="msg ${c}">${icon(i)}<span>${esc(m)}</span></div>`).join("");
  $("#resRestore").classList.toggle("hidden", !ev.injected);
  if (st && st.failed > 0) {
    $("#resUntranslated").classList.remove("hidden");
    $("#resUntranslatedCount").textContent = st.failed;
  } else {
    $("#resUntranslated").classList.add("hidden");
  }
  $("#resExport").classList.toggle("hidden", !ok);
  if (ok && S.game) { S.game.can_export = true; S.game.russified = true; }
  errs.forEach((e) => log(e, "e"));
  log(ok ? "Готово" : ev.cancelled ? "Остановлено" : "Завершено с ошибкой", ok ? "s" : "e");
  reloadInit();
  updateRunState();
  if (S.game && S.game.path) loadProjectProgress(S.game.path);
}

/* ---------------- загрузки ---------------- */

function startDownloadUi(task) {
  S.downloads[task] = true;
  S.busy = true;
  const box = task === "machine" ? $("#mtProgress") : $("#localProgress");
  box.classList.remove("hidden");
  box.querySelector(".bar").classList.add("indeterminate");
  box.querySelector(".dl-text").textContent = "Начинаю загрузку…";
  box.querySelector(".dl-notes").innerHTML = "";
  if (task !== "machine") $("#localFail").classList.add("hidden");
  renderMachine(); renderPresets(); updateRunState();
  if ($("#page-models").classList.contains("active")) renderModels();
}

/* Сбой сети во время загрузки: что случилось и что программа делает дальше (последние 4). */
function addDlNote(box, text) {
  const notes = box.querySelector(".dl-notes");
  const time = new Date().toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  notes.insertAdjacentHTML("beforeend", `<div>${esc(time)} — ${esc(text)}</div>`);
  while (notes.children.length > 4) notes.firstElementChild.remove();
}

function onDownload(ev) {
  const box = ev.task === "machine" ? $("#mtProgress") : $("#localProgress");
  if (ev.note && !ev.done && !ev.error) { box.classList.remove("hidden"); addDlNote(box, ev.note); return; }
  const bar = box.querySelector(".bar");
  box.classList.remove("hidden");
  if (ev.fraction != null) {
    bar.classList.remove("indeterminate");
    bar.querySelector(".bar-fill").style.width = (ev.fraction * 100).toFixed(1) + "%";
  } else if (!ev.done && !ev.error) {
    bar.classList.add("indeterminate");
  }
  box.querySelector(".dl-text").textContent = ev.error ? "Ошибка: " + ev.error : ev.message || "";
  const modelsRow = $(`#models-dl`);
  if (modelsRow) modelsRow.textContent = ev.error ? "Ошибка: " + ev.error : ev.message || "";
  if (ev.done || ev.error) {
    delete S.downloads[ev.task];
    S.busy = false;
    if (ev.done) { toast(ev.message || "Готово"); setTimeout(() => box.classList.add("hidden"), 1500); }
    else if (!ev.cancelled) toast(ev.error, true);
    if (ev.error && ev.task.startsWith("local:")) { box.classList.add("hidden"); showDlFail(ev); }
    reloadInit().then(() => { loadHardware(); if ($("#page-models").classList.contains("active")) renderModels(); });
  }
}

/* Модель не скачалась: причина, сколько уже скачано, и все пути дальше — продолжить, скачать
   вручную (браузером, по любой из ссылок), указать скачанный файл, открыть журнал загрузки. */
function showDlFail(ev) {
  const id = ev.task.slice(6);
  const p = (S.init.presets || []).find((x) => x.id === id) || { title: "Модель", size_gb: 0 };
  const box = $("#localFail");
  const kept = ev.partial && !/сохранено/.test(ev.error || "") ? `Скачано ${size(ev.partial)} из ${p.size_gb.toFixed(2)} ГБ — при повторе загрузка продолжится с этого места.` : "";
  const urls = ev.urls || [];
  const hosts = urls.map((u) => { try { return new URL(u).host.replace(/^www\./, ""); } catch (e) { return u; } });
  box.innerHTML = `<div class="msg ${ev.cancelled ? "w" : "e"}">${icon(ev.cancelled ? "pause" : "x-circle")}<div>
      <b>${ev.cancelled ? "Загрузка остановлена" : esc(p.title) + " не скачалась"}</b>
      ${ev.cancelled ? "" : `<span>${esc(ev.error)}</span>`}
      ${kept ? `<span class="muted small">${esc(kept)}</span>` : ""}</div></div>
    <div class="row gap">
      <button class="btn sm" data-fail="retry">${icon("download")}${ev.partial ? "Продолжить загрузку" : "Скачать ещё раз"}</button>
      ${urls.length ? `<button class="btn ghost sm" data-fail="manual">${icon("globe")}Скачать вручную</button>` : ""}
      <button class="btn ghost sm" data-fail="file">${icon("folder-open")}Указать скачанный файл</button>
      ${ev.log ? `<button class="btn ghost sm" data-fail="log">${icon("info")}Журнал загрузки</button>` : ""}
    </div>
    <div class="manual hidden"><span>Скачайте файл браузером по любой ссылке (это один и тот же файл), затем нажмите «Указать скачанный файл»:</span>
      ${urls.map((u, i) => `<a href="#" data-url="${esc(u)}">${esc(hosts[i])}${i ? " (зеркало)" : ""}</a>`).join("")}
      ${ev.log ? `<span class="muted small">Если пишете автору — приложите журнал: ${esc(ev.log)}</span>` : ""}</div>`;
  box.classList.remove("hidden");
  $$("[data-fail]", box).forEach((b) => b.addEventListener("click", async (e) => {
    const act = b.dataset.fail;
    if (act === "retry") {
      const r = await api().download_local(id);
      if (!r.ok) return toast(r.error, true);
      startDownloadUi("local:" + id);
    } else if (act === "manual") box.querySelector(".manual").classList.toggle("hidden");
    else if (act === "file") importLocalModel(id);
    else if (act === "log") api().open_download_log();
  }));
  $$("[data-url]", box).forEach((a) => a.addEventListener("click", (e) => { e.preventDefault(); api().open_url(a.dataset.url); }));
}

async function importLocalModel(id) {
  if (!id) return toast("Сначала выберите модель в списке.", true);
  const r = await api().import_local_model(id);
  if (!r.ok) { if (r.error) toast(r.error, true); return; }
  toast(r.message || "Модель подключена!");
  await reloadInit();
  if (typeof updateStudioModelDisplay === "function") updateStudioModelDisplay();
  if ($("#page-models").classList.contains("active")) renderModels();
}

async function reloadInit() {
  const keep = S.init.settings;
  S.init = await api().init();
  S.init.settings = { ...keep, ...S.init.settings };
  renderMachine();
  renderPresets();
  updateRunState();
}

/* ---------------- модели ---------------- */

async function renderModels() {
  const r = await api().models_overview();
  $("#dataDir").textContent = r.data_dir;
  $("#memInfo").textContent = (r.memory_bytes ? `Занимает ${size(r.memory_bytes)}. ` : "") +
    "Уже переведённые строки — повторный запуск и другие игры не тратят на них время и деньги.";
  const busy = S.busy;
  const modelRow = (m) => {
    const state = m.installed ? `Готова к работе · ${size(m.bytes)}` : m.download_gb ? `Не скачана · ${m.download_gb.toFixed(1)} ГБ` : "Не скачана";
    const installedChip = m.installed ? '<span class="chip good">Установлена</span>' : "";
    const action = m.installed
      ? `<button class="btn ghost sm" data-del="${m.kind}:${m.id}" ${busy ? "disabled" : ""}>${icon("trash")}Удалить</button>`
      : m.kind !== "runtime" ? `<button class="btn sm" data-get="${m.kind}:${m.id}" ${busy ? "disabled" : ""}>${icon("download")}Скачать</button>` : "";
    return `<div class="list-row model-row">
      <div class="grow"><div class="model-row-head"><b>${esc(m.title)}</b>${installedChip}</div><div class="muted small">${state}</div></div>${action}</div>`;
  };
  const modelGroups = [
    ["local", "Локальные LLM", "GGUF · llama.cpp"],
    ["machine", "Машинный перевод", "быстро · офлайн"],
    ["runtime", "Служебные компоненты", "для работы нейросети"],
  ];
  const knownKinds = new Set(modelGroups.map(([kind]) => kind));
  let modelHtml = "";
  for (const [kind, title, hint] of modelGroups) {
    const items = r.items.filter((m) => m.kind === kind);
    if (!items.length) continue;
    modelHtml += `<section class="model-section"><div class="model-group-title"><span>${esc(title)}</span><small>${esc(hint)}</small></div><div class="card model-group-card">${items.map(modelRow).join("")}</div></section>`;
  }
  const otherModels = r.items.filter((m) => !knownKinds.has(m.kind));
  if (otherModels.length) modelHtml += `<section class="model-section"><div class="model-group-title"><span>Другие модели</span><small>дополнительные компоненты</small></div><div class="card model-group-card">${otherModels.map(modelRow).join("")}</div></section>`;
  $("#modelsList").innerHTML = modelHtml + (busy ? `<div class="list-row"><div class="grow muted small" id="models-dl">Идёт загрузка…</div>
      <button class="btn ghost sm" id="cancelDl">${icon("x")}Отменить</button></div>` : "");
  const installedCount = r.items.filter((m) => m.installed).length;
  if ($("#modelsInstalledCount")) $("#modelsInstalledCount").textContent = `Установлено ${installedCount} из ${r.items.length}`;
  const recommended = r.items.find((m) => m.kind === "local" && m.installed);
  if ($("#modelsRecommended")) {
    $("#modelsRecommended").textContent = recommended
      ? `рекомендуется ${recommended.title.replace(/\s*\(.*?\)/, "")}`
      : "локальная LLM пока не установлена";
  }
  const hw = S.hw && S.hw.gpus && S.hw.gpus[0];
  if ($("#modelsHwText")) {
    $("#modelsHwText").textContent = hw
      ? `${hw.name} · ${Math.round(hw.vram_gb)} ГБ VRAM` + (S.hw.ram_gb ? ` · ОЗУ ${Math.round(S.hw.ram_gb)} ГБ` : "")
      : "Видеокарта не определена — локальные модели смогут работать на процессоре.";
  }
  $$("[data-del]").forEach((b) => b.addEventListener("click", () => {
    const [kind, id] = b.dataset.del.split(":");
    confirmBox("Удалить модель?", "Файлы модели будут удалены с диска. Скачать её можно снова в любой момент.", async () => {
      const res = await api().delete_model(kind, id);
      if (!res.ok) toast(res.error, true);
      await reloadInit(); renderModels();
    });
  }));
  $$("[data-get]").forEach((b) => b.addEventListener("click", async () => {
    const [kind, id] = b.dataset.get.split(":");
    const res = kind === "machine" ? await api().download_machine() : await api().download_local(id);
    if (!res.ok) return toast(res.error, true);
    startDownloadUi(kind === "machine" ? "machine" : "local:" + id);
  }));
  const c = $("#cancelDl");
  if (c) c.addEventListener("click", () => api().cancel_task());
  renderGgufDiskList();
}

async function renderGgufDiskList() {
  const listEl = $("#ggufDiskList");
  const totEl = $("#ggufDiskTotal");
  if (!listEl) return;
  try {
    const r = await api().models_disk_list();
    if (!r || !r.ok) {
      if (totEl) totEl.textContent = (r && r.error) || "Не удалось прочитать папку GGUF";
      return;
    }
    if (totEl) totEl.textContent = r.files.length ? `Файлов: ${r.files.length} · Занято: ${r.total_gb} ГБ` : "Папка models/gguf пуста";
    if (!r.files.length) {
      listEl.innerHTML = `<div class="muted small">Локальных GGUF-файлов пока нет.</div>`;
      return;
    }
    listEl.innerHTML = r.files.map((f) => `
      <div class="list-row">
        <span class="i big">${svg(f.partial ? "alert" : "chip")}</span>
        <div class="grow">
          <b class="mono small">${esc(f.name)}</b>
          <div class="muted small">${f.partial ? "Незавершённая загрузка (.part)" : "Готова к работе"} · ${f.size_gb} ГБ</div>
        </div>
        <button class="btn ghost sm danger gguf-del-btn" data-fname="${esc(f.name)}">${icon("trash")}Удалить</button>
      </div>
    `).join("");
    listEl.querySelectorAll(".gguf-del-btn").forEach((b) => {
      b.addEventListener("click", () => {
        const fn = b.dataset.fname;
        confirmBox("Удалить файл с диска?", `Файл «${fn}» будет безвозвратно удалён из models/gguf.`, async () => {
          const dr = await api().models_disk_delete(fn);
          toast(dr && dr.ok ? dr.message : ((dr && dr.error) || "Ошибка удаления"), !(dr && dr.ok));
          renderGgufDiskList();
          await reloadInit();
          renderModels();
        });
      });
    });
  } catch (e) {
    if (totEl) totEl.textContent = "Ошибка чтения models/gguf";
  }
}

/* ---------------- настройки ---------------- */

function fillSettings() {
  const st = S.init.settings;
  $("#setDataDir").textContent = S.init.data_dir;
  $("#setFont").textContent = st.font_path || "Встроенный PT Sans";
  $("#setThreads").value = st.threads || 0;
  $("#setParallel").value = st.cloud_parallel || 4;
  $("#setGguf").textContent = st.local_custom_model || "Не используется — пресет из списка моделей";
  if ($("#setContextMemory")) {
    $("#setContextMemory").checked = st.context_memory !== false;
  }
  if ($("#setAutoFont")) {
    $("#setAutoFont").checked = st.auto_font !== false;
  }
  if ($("#setLlmProfile")) {
    $("#setLlmProfile").value = st.llm_profile || "auto";
  }
  if ($("#setCloseBehavior")) {
    $("#setCloseBehavior").value = st.close_behavior || "ask";
  }
  if ($("#setShowKitsu")) {
    const showK = localStorage.getItem("kotodama_show_kitsu") !== "false";
    $("#setShowKitsu").checked = showK;
    const km = $("#kitsuMascotCard");
    if (km) km.classList.toggle("hidden", !showK);
  }
  if ($("#setSaveBackup")) {
    const savedBackup = localStorage.getItem("kotodama_save_backup");
    if (savedBackup !== null) $("#setSaveBackup").checked = (savedBackup === "true");
    $("#setSaveBackup").onchange = (e) => {
      localStorage.setItem("kotodama_save_backup", e.target.checked);
      api().save_settings({ save_backup: e.target.checked });
    };
  }
  if ($("#setInstallUrm")) {
    const savedUrm = localStorage.getItem("kotodama_install_urm");
    if (savedUrm !== null) $("#setInstallUrm").checked = (savedUrm === "true");
    $("#setInstallUrm").onchange = (e) => {
      localStorage.setItem("kotodama_install_urm", e.target.checked);
      api().save_settings({ install_urm: e.target.checked });
    };
  }
  if ($("#setCheckUpdates")) {
    $("#setCheckUpdates").checked = st.check_updates === true;
    $("#setCheckUpdates").onchange = (e) => {
      S.init.settings.check_updates = e.target.checked;
      api().save_settings({ check_updates: e.target.checked });
      toast(e.target.checked ? "Проверка обновлений при запуске включена." : "Проверка обновлений при запуске отключена.");
    };
  }
  renderUpdateState(S.updateInfo || null);
}

/* ---------------- откат ---------------- */

function restoreGame(path, fromResult = false) {
  if (!path) return;
  confirmBox("Откатить перевод Kotodama?", "Игре вернутся оригинальные файлы, все изменения будут удалены. Перевод сохранится в программе — повторный перевод будет быстрым.", async () => {
    const selectionAtStart = gameSelectionSeq;
    const r = await api().restore(path);
    const msg = (r && r.notes && r.notes.length)
      ? r.notes.join(" ")
      : (r && r.ok ? (r.message || "Перевод откачен") : ((r && r.error) || "Ошибка отката"));
    toast(msg, !(r && r.ok));
    if (fromResult) { S.running = false; showPage("main"); }
    // Refresh the card only while this is still the selected game; a click on
    // another game made during the restore must not be undone by us.
    if (selectionAtStart === gameSelectionSeq) await detectGame(path, true);
    loadLibrary(true);
  });
}

function deleteTranslation(path, fromResult = false) {
  if (!path) return;
  confirmBox("Удалить перевод полностью?", "Оригинальные файлы игры будут восстановлены, а сохранённый проект, кэш и все данные перевода — безвозвратно удалены. Игра вернётся к исходному состоянию.", async () => {
    const selectionAtStart = gameSelectionSeq;
    toast("Удаление перевода и сброс игры…");
    const r = await api().delete_translation(path);
    if (r && r.ok) {
      toast(r.message || "Перевод полностью удалён. Игра возвращена к исходному состоянию.");
    } else {
      toast((r && r.error) || "Ошибка при удалении перевода", true);
    }
    if (fromResult) { S.running = false; showPage("main"); }
    if (selectionAtStart === gameSelectionSeq) await detectGame(path, true);
    loadLibrary(true);
  });
}

function retranslateGame(path) {
  if (!path) return;
  confirmBox("Перевести с нуля?", "Весь старый перевод и сохранённый кэш проекта будут полностью удалены. Игра будет переведена заново с чистого листа выбранным способом перевода.", async () => {
    const selectionAtStart = gameSelectionSeq;
    toast("Очистка старого перевода…");
    const delRes = await api().delete_translation(path);
    if (!delRes || !delRes.ok) {
      return toast((delRes && delRes.error) || "Не удалось очистить старый перевод", true);
    }
    // A newer explicit game selection made while cleanup ran must not be undone.
    if (selectionAtStart !== gameSelectionSeq) return;
    const detected = await detectGame(path, true);
    if (!detected || !S.game || !samePath(S.game.path, path)) return;
    showPage("main");
    S.reuseNext = false;
    S.forceFreshNext = true;
    start(null, path);
  });
}

/* ---------------- мои игры ---------------- */

async function loadLibrary(refresh) {
  const libraryCacheKey = "kotodama_library_cache_v1";
  if (!S.lib.loaded && !refresh) {
    let cached = null;
    try {
      const raw = localStorage.getItem(libraryCacheKey);
      cached = raw ? JSON.parse(raw) : null;
    } catch (e) { cached = null; }
    if (!cached || !Array.isArray(cached.games) || !cached.games.length) {
      try {
        const diskCache = await api().library_cached();
        if (diskCache && diskCache.ok && Array.isArray(diskCache.games) && diskCache.games.length) cached = diskCache;
      } catch (e) { /* старый кэш не обязателен */ }
    }
    if (cached && Array.isArray(cached.games) && cached.games.length) {
      const cachedPaths = new Set(cached.games.map((g) => (g.path || "").toLowerCase()));
      const justAdded = (S.lib.games || []).filter((g) => !cachedPaths.has((g.path || "").toLowerCase()));
      S.lib.games = [...cached.games, ...justAdded];
      S.lib.scannedAt = Number(cached.scanned_at) || 0;
      S.lib.loaded = true;
      S.lib.scanning = true;
      renderGames();
      setLibStatus("Показываю сохранённый список — обновляю…", true);
    } else {
      updateHeroDeck(null);
    }
  }
  if (S.lib.loaded && !refresh) renderGames();
  else setLibStatus("Ищу игры на компьютере…", true);
  let r;
  try {
    r = await api().library(!!refresh);
  } catch (e) {
    setLibStatus("Не удалось обновить список игр");
    return;
  }
  S.lib.games = r.games || [];
  S.lib.scannedAt = r.scanned_at || 0;
  S.lib.scanning = !!r.scanning;
  S.lib.loaded = true;
  if (S.lib.scanning) setLibStatus(S.lib.games.length ? "Обновляю список игр…" : "Ищу игры на компьютере…", true);
  else setLibStatus(libSummary());
  if (S.lib.games.length) {
    try {
      localStorage.setItem(libraryCacheKey, JSON.stringify({ games: S.lib.games, scanned_at: S.lib.scannedAt }));
    } catch (e) { /* кэш ускоряет только следующий запуск */ }
  }
  renderGames();
}

function onLibrary(ev) {
  S.lib.games = ev.games || [];
  S.lib.scanning = false;
  S.lib.scannedAt = ev.scanned_at || 0;
  S.lib.loaded = true;
  setLibStatus(ev.error ? "Поиск прервался: " + ev.error : libSummary());
  renderGames();
}

function libSummary(shown = null) {
  const n = S.lib.games.length;
  if (!n) return "Игры не найдены.";
  const when = S.lib.scannedAt ? new Date(S.lib.scannedAt * 1000).toLocaleString("ru-RU", { day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" }) : "";
  const visible = shown !== null ? shown : n;
  return (visible === n ? `Найдено игр: ${n}` : `Показано игр: ${visible} из ${n}`)
    + (when ? ` · список обновлён ${when}` : "");
}

function setLibStatus(text, busy = false) {
  $("#libStatus").innerHTML = (busy ? '<span class="spinner"></span>' : "") + `<span>${esc(text)}</span>`;
  $("#libRefresh").classList.toggle("spin", busy);
}

function gameKind(g) {
  if (["unreal", "godot"].includes(g.engine) && !(g.sources || [g.source]).includes("xbox")) g.supported = true;
  if (g.russified) return "russified";
  if (g.supported) return "supported";
  return "overlay";
}

/* Одна и та же папка может прийти записанной по-разному (регистр, слэши, «\» в конце). */
const pathKey = (p) => String(p || "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
const samePath = (a, b) => !!a && !!b && pathKey(a) === pathKey(b);

/* Файлы игры изменились (русификация, архив, откат) — программа перечитала её состояние с диска:
   обновляем список, открытую карточку и главную страницу, если там выбрана эта же игра, — чтобы
   кнопки («Откатить», «Создать файл…») и статус не остались прежними до перезапуска. */
function onGameStatus(g) {
  if (!g || !g.path) return;
  if (["unreal", "godot"].includes(g.engine) && !(g.sources || [g.source]).includes("xbox")) g.supported = true;
  upsertGame(g);
  if (S.lib.loaded) renderGames();
  const cur = S.lib.current;
  if (cur && samePath(cur.path, g.path) && !$("#gameModal").classList.contains("hidden")) {
    openGame(S.lib.games.find((x) => samePath(x.path, g.path)), true);
  }
  const sg = S.game;
  if (sg && samePath(sg.path, g.path) && !S.running && (!!sg.russified !== !!g.russified ||
      (g.russified && (sg.intact !== false) !== (g.intact !== false)) || !!sg.from_package !== !!g.from_package)) {
    detectGame(sg.path, true, { background: true });
  }
}

function upsertGame(g) {
  if (g && ["unreal", "godot"].includes(g.engine) && !(g.sources || [g.source]).includes("xbox")) g.supported = true;
  const i = S.lib.games.findIndex((x) => samePath(x.path, g.path));
  if (i >= 0) S.lib.games[i] = { ...S.lib.games[i], ...g, path: S.lib.games[i].path };
  else S.lib.games.push(g);
}

function updateHeroDeck(g) {
  const deck = $("#heroDeck");
  if (!deck) return;
  if (!g) {
    const t = $("#heroDeckTitle");
    if (t) t.textContent = "Выберите игру для локализации";
    const p = $("#heroDeckPath");
    if (p) p.textContent = "Нажмите на любую карточку ниже, чтобы подготовить к русификации";
    const hp = $("#heroDeckProgress");
    if (hp) hp.classList.add("hidden");
    const c = $("#heroDeckCover");
    if (c) c.style.backgroundImage = "none";
    const m = $("#heroDeckMeta");
    if (m) m.innerHTML = `<span class="chip accent">Kotodama AI Engine</span><span class="chip ok">● Все системы готовы</span>`;
    const acts = $("#heroDeckActions");
    if (acts) acts.classList.add("hidden");
    const more = $("#heroMoreActions");
    if (more) more.style.display = "none";
    return;
  }

  S.heroSelectedGame = g;
  const t = $("#heroDeckTitle");
  if (t) t.textContent = g.title || "Без названия";
  const p = $("#heroDeckPath");
  if (p) p.textContent = g.path || "";
  const hp = $("#heroDeckProgress");
  if (hp) {
    const total = Number(g.total) || 0;
    if (total > 0) {
      const done = Number(g.translated) || 0;
      const pct = Math.max(0, Math.min(100, Math.round((done / total) * 100)));
      hp.classList.remove("hidden");
      if ($("#heroDeckPct")) $("#heroDeckPct").textContent = pct + "%";
      if ($("#heroDeckFill")) $("#heroDeckFill").style.width = pct + "%";
      if ($("#heroDeckCaption")) $("#heroDeckCaption").textContent = `${done.toLocaleString("ru-RU")} из ${total.toLocaleString("ru-RU")} строк переведено`;
    } else {
      hp.classList.add("hidden");
    }
  }

  const c = $("#heroDeckCover");
  if (c) {
    if (g.cover) {
      c.style.backgroundImage = `url("${g.cover}")`;
    } else {
      c.style.backgroundImage = `radial-gradient(circle at 75% 20%, hsl(${hue(g.title || "")}, 60%, 25%) 0%, #080b12 75%)`;
    }
  }

  const sub = $("#heroDeckSubtag");
  if (sub) {
    sub.textContent = g.russified ? "LOCALIZATION INSTALLED // 翻訳完了" : (g.supported ? "ENGINE READY // 解析完了" : "OVERLAY MODE // 画面認識");
  }

  const m = $("#heroDeckMeta");
  if (m) {
    const eng = g.engine_title || (g.engine ? g.engine.toUpperCase() : "GAME");
    let stChip = `<span class="chip ok">● Готово к переводу</span>`;
    if (g.russified && g.intact === false) {
      stChip = `<span class="chip warn">▲ Перевод требует обновления</span>`;
    } else if (g.russified) {
      stChip = `<span class="chip ok">✔ Русифицировано</span>`;
    } else if (!g.supported) {
      stChip = `<span class="chip info">✦ Только живой оверлей</span>`;
    }
    m.innerHTML = `<span class="chip accent">${icon("gamepad")}${esc(eng)}</span>${stChip}`;
  }

  const acts = $("#heroDeckActions");
  if (acts) {
    acts.classList.remove("hidden");
    const primaryBtn = $("#heroDeckPrimary");
    if (primaryBtn) {
      if (g.russified && g.intact === false) {
        primaryBtn.innerHTML = `${icon("refresh")}Обновить перевод`;
        primaryBtn.dataset.act = "reapply";
      } else if (g.russified) {
        primaryBtn.innerHTML = `${icon("play")}Играть`;
        primaryBtn.dataset.act = "play";
      } else if (g.supported) {
        const partial = Number(g.total) > 0 && Number(g.translated) > 0 && Number(g.translated) < Number(g.total);
        primaryBtn.innerHTML = `${icon(partial ? "play" : "globe")}${partial ? "Продолжить перевод" : "Русифицировать"}`;
        primaryBtn.dataset.act = "russify";
      } else {
        primaryBtn.innerHTML = `${icon("live")}Живой перевод`;
        primaryBtn.dataset.act = "live";
      }
    }

    const queueBtn = $("#heroDeckQueue");
    if (queueBtn) {
      queueBtn.style.display = (g.supported || g.russified) ? "inline-flex" : "none";
    }

    const scratchBtn = $("#heroDeckScratch");
    if (scratchBtn) {
      scratchBtn.style.display = (g.russified || g.total) ? "inline-flex" : "none";
    }

    const delBtn = $("#heroDeckDelete");
    if (delBtn) {
      delBtn.style.display = (g.russified || g.total) ? "inline-flex" : "none";
    }

    const more = $("#heroMoreActions");
    if (more) {
      const showMore = (scratchBtn && scratchBtn.style.display !== "none") || (delBtn && delBtn.style.display !== "none");
      more.style.display = showMore ? "inline-block" : "none";
    }
  }

  $$(".gcard").forEach((card) => {
    card.classList.toggle("selected-hero", card.dataset.path === g.path);
  });
}

function renderGames() {
  const all = S.lib.games;
  const counts = { all: 0, supported: 0, russified: 0, overlay: 0, hidden: 0, rpgmaker: 0, unity: 0, renpy: 0, unreal: 0, godot: 0, wolf: 0 };
  all.forEach((g) => {
    if (g.hidden) { counts.hidden++; return; }
    counts.all++;
    counts[gameKind(g)]++;
    if (g.engine === "rpgmaker") counts.rpgmaker++;
    else if (g.engine === "unity") counts.unity++;
    else if (g.engine === "renpy") counts.renpy++;
    else if (g.engine === "unreal") counts.unreal++;
    else if (g.engine === "godot") counts.godot++;
    else if (g.engine === "wolf") counts.wolf++;
  });
  counts.supported += counts.russified;
  if (S.lib.status === "hidden" && !counts.hidden) {        // вернули последнюю скрытую — назад ко всем
    S.lib.status = "all";
    $$('#gameFilters .filter[data-filter-group="status"]').forEach((x) => {
      const on = x.dataset.filterValue === "all";
      x.classList.toggle("active", on);
      x.setAttribute("aria-pressed", on ? "true" : "false");
    });
  }
  $("#filterHidden").classList.toggle("hidden", !counts.hidden);
  $$("[data-cnt]").forEach((el) => { el.textContent = counts[el.dataset.cnt] ? " " + counts[el.dataset.cnt] : ""; });
  const q = S.lib.search;
  const filterStatus = S.lib.status || "all";
  const filterEngine = S.lib.engine || "all";
  const filterService = S.lib.service || "all";
  const splitCamel = (s) => String(s || "").replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/([A-Z])([A-Z][a-z])/g, "$1 $2");
  const matchesGameQuery = (g, rawQ) => {
    if (!rawQ) return true;
    const rawHay = [g.title, g.name, g.path, g.engine, g.engine_title, ...(g.sources || [g.source])].filter(Boolean).join(" ");
    const spaced = splitCamel(rawHay).toLowerCase().replace(/[_\-.:'’\/\\()\[\]]+/g, " ");
    const compact = rawHay.toLowerCase().replace(/[^a-z0-9а-яё]+/gi, "");
    const qTokens = rawQ.toLowerCase().split(/[\s_\-.:'’\/\\()\[\]]+/).filter(Boolean);
    const qCompact = qTokens.join("");
    if (!qTokens.length) return true;
    if (qCompact && compact.includes(qCompact)) return true;
    return qTokens.every((t) => spaced.includes(t) || compact.includes(t));
  };
  const list = all.filter((g) => {
    if (!matchesGameQuery(g, q)) return false;
    if (filterStatus === "hidden") return !!g.hidden && (filterEngine === "all" || g.engine === filterEngine);
    if (g.hidden) return false;
    const k = gameKind(g);
    if (filterStatus === "supported" && !(g.supported || g.russified)) return false;
    if (filterStatus === "russified" && k !== "russified") return false;
    if (filterService === "overlay" && k !== "overlay") return false;
    if (filterEngine !== "all" && g.engine !== filterEngine) return false;
    return true;
  });
  const sortBy = $("#gameSort") ? $("#gameSort").value : "default";
  if (sortBy === "title") list.sort((a, b) => String(a.title || "").localeCompare(String(b.title || ""), "ru"));
  else if (sortBy === "status") list.sort((a, b) => (b.russified ? 2 : b.supported ? 1 : 0) - (a.russified ? 2 : a.supported ? 1 : 0));
  else if (sortBy === "engine") list.sort((a, b) => String(a.engine || "").localeCompare(String(b.engine || "")));
  $("#gamesGrid").innerHTML = list.map(cardHtml).join("");
  if (!S.lib.scanning && S.lib.loaded) {
    const hasActiveFilters = !!q || filterStatus !== "all" || filterEngine !== "all" || filterService !== "all";
    setLibStatus(libSummary(hasActiveFilters ? list.length : null));
  }
  const empty = !list.length && !(S.lib.scanning && !all.length);
  $("#gamesEmpty").classList.toggle("hidden", !empty);
  if (empty) {
    $("#gamesEmptyTitle").textContent = all.length ? "Ничего не найдено" : "Игры не найдены";
    const hasGameFilter = !!q || filterStatus !== "all" || filterEngine !== "all" || filterService !== "all";
    if (all.length && hasGameFilter) {
      $("#gamesEmptyText").innerHTML = `В текущем фильтре совпадений нет. <button type="button" class="btn ghost sm" id="gamesResetFilterBtn" style="margin-left:6px;">Искать во всех играх</button>`;
      const rst = $("#gamesResetFilterBtn");
      if (rst) rst.onclick = () => {
        S.lib.status = "all";
        S.lib.engine = "all";
        S.lib.service = "all";
        $$("#gameFilters .filter").forEach((x) => {
          const on = x.dataset.filterValue === "all";
          x.classList.toggle("active", on);
          x.setAttribute("aria-pressed", on ? "true" : "false");
        });
        renderGames();
      };
    } else {
      $("#gamesEmptyText").textContent = all.length ? "Попробуйте другой запрос или фильтр."
        : "Добавьте папку игры вручную или укажите папки для поиска в настройках.";
    }
    updateHeroDeck(null);
  } else {
    const preferred = S.game || S.lib.current || null;
    const spotlight = (S.heroSelectedGame && list.find((x) => x.path === S.heroSelectedGame.path))
      || (preferred && list.find((x) => samePath(x.path, preferred.path)))
      || list.find((x) => x.russified)
      || list.find((x) => x.supported)
      || list[0];
    updateHeroDeck(spotlight);
  }
  $$("#gamesGrid .gcard").forEach((el) => {
    const selectCard = () => {
      const g = S.lib.games.find((x) => x.path === el.dataset.path);
      if (g) {
        S.lib.current = g;
        updateHeroDeck(g);
        // Выбор карточки в «Моих играх» — это выбор активной игры.
        // Иначе после возврата на «Русификацию» остаются строки и прогресс
        // предыдущего проекта, а кнопка «Продолжить перевод» ведёт не туда.
        detectGame(g.path, true);
        api().library_status(g.path);
      }
    };
    el.addEventListener("click", selectCard);
    el.addEventListener("keydown", (e) => {
      if (e.key !== "Enter" && e.key !== " ") return;
      e.preventDefault();
      selectCard();
    });
    const img = el.querySelector("img");
    if (img) img.addEventListener("error", () => coverFallback(img, el.dataset.appid, el.dataset.title), { once: true });
  });
}

function hue(s) {
  let h = 0;
  for (const c of String(s)) h = (h * 31 + c.charCodeAt(0)) % 360;
  return h;
}

function initials(t) {
  const words = String(t).replace(/[^\p{L}\p{N} ]/gu, " ").split(/\s+/).filter(Boolean);
  return ((words[0] || "?")[0] + (words[1] ? words[1][0] : "")).toUpperCase();
}

function engineWatermark(engine) {
  switch (engine) {
    case "unity":
      return '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 2L3 7v10l9 5 9-5V7l-9-5zm0 2.2L18.8 8 12 11.8 5.2 8 12 4.2zM5 9.4l6 3.3v6.7L5 16.1V9.4zm8 10v-6.7l6-3.3v6.7l-6 3.3z"/></svg>';
    case "renpy":
      return '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z"/></svg>';
    case "rpgmaker":
      return '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 2l2.4 7.2h7.6l-6.1 4.5 2.3 7.3-6.2-4.6-6.2 4.6 2.3-7.3-6.1-4.5h7.6z"/></svg>';
    case "unreal":
      return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="9"/><path d="M12 6v6l4 4M8 12h8"/></svg>';
    case "godot":
      return '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 2a4 4 0 0 0-4 4v1H6a3 3 0 0 0-3 3v8a3 3 0 0 0 3 3h12a3 3 0 0 0 3-3v-8a3 3 0 0 0-3-3h-2V6a4 4 0 0 0-4-4zm0 2a2 2 0 0 1 2 2v1h-4V6a2 2 0 0 1 2-2zm-3 8a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm6 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z"/></svg>';
    default:
      return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><rect x="2" y="6" width="20" height="12" rx="4"/><path d="M6 12h4M8 10v4M15 11h.01M18 13h.01"/></svg>';
  }
}

function placeholder(g) {
  const h = hue(g.title || "");
  const eng = g.engine || "other";
  const engTitle = esc(g.engine_title || "Игра");
  const init = esc(initials(g.title || "?"));
  const wm = engineWatermark(eng);
  return `<div class="gph gph-${eng}" style="--h:${h}">
    <div class="gph-bg"></div>
    <div class="gph-watermark" aria-hidden="true">${wm}</div>
    <div class="gph-top">
      <div class="gph-crest"><span class="gph-init">${init}</span></div>
      <div class="gph-engine-tag"><span class="engine-dot"></span>${engTitle}</div>
    </div>
    <div class="gph-title">${esc(g.title || "")}</div>
  </div>`;
}

async function coverFallback(img, appid, title) {
  // нет интернета — обложка из кэша Steam; нет и её — заглушка с инициалами (цвет — от названия)
  const data = appid ? await api().game_cover(appid) : "";
  if (data) { img.src = data; return; }
  const g = S.lib.games.find((x) => x.title === title) || { title, engine_title: "" };
  const box = document.createElement("div");
  box.innerHTML = placeholder(g);
  img.replaceWith(box.firstElementChild || box.firstChild);
}

function statusBadge(g) {
  if (g.russified && g.intact === false) {
    return `<span class="gstatus warn"><span class="status-dot"></span>Слетел</span>`;
  }
  if (g.russified) {
    return `<span class="gstatus ok"><span class="status-dot"></span>На русском</span>`;
  }
  if (g.supported) {
    return `<span class="gstatus ready"><span class="status-dot"></span>Можно перевести</span>`;
  }
  return `<span class="gstatus overlay"><span class="status-dot"></span>Оверлей</span>`;
}

function cardHtml(g) {
  if (["unreal", "godot"].includes(g.engine) && !(g.sources || [g.source]).includes("xbox")) g.supported = true;
  const cover = g.cover ? `<img src="${esc(g.cover)}" alt="" loading="lazy">` : placeholder(g);
  const src = (g.sources || [g.source]).map((x) => ({ steam: "Steam", gog: "GOG", epic: "Epic", ubisoft: "Ubisoft", itch: "itch.io", xbox: "Game Pass", registry: "", folder: "", manual: "вручную", russified: "" }[x] ?? x)).filter(Boolean);
  const eng = g.engine || "unknown";
  return `<div class="gcard engine-${esc(eng)}" role="button" tabindex="0" aria-label="Выбрать игру ${esc(g.title)}" data-path="${esc(g.path)}" data-appid="${esc(g.appid || "")}" data-title="${esc(g.title)}" title="${esc(g.path)}">
    <div class="gcover" style="--h:${hue(g.title)}">${cover}${statusBadge(g)}</div>
    <div class="gbody">
      <div class="gtitle" title="${esc(g.title)}">${esc(g.title)}</div>
      <div class="gmeta">
        <span class="chip engine-chip engine-${esc(eng)} ${g.supported ? "accent" : ""}">${esc(g.engine_title || "?")}</span>
        ${src.length ? `<span class="src">${esc(src.join(" · "))}</span>` : ""}
      </div>
    </div>
  </div>`;
}

function openGame(g, fresh = false) {
  if (!g) return;
  if (["unreal", "godot"].includes(g.engine) && !(g.sources || [g.source]).includes("xbox")) g.supported = true;
  S.lib.current = g;
  updateHeroDeck(g);
  // карточку рисуем сразу, а состояние перечитываем с диска — придёт событием game_status
  if (!fresh) api().library_status(g.path);
  const m = $("#gameModal");
  const cover = $("#gmCover");
  cover.innerHTML = g.cover ? `<img src="${esc(g.cover)}" alt="">` : placeholder(g);
  cover.style.setProperty("--h", hue(g.title));
  const img = cover.querySelector("img");
  if (img) img.addEventListener("error", () => coverFallback(img, g.appid, g.title), { once: true });
  $("#gmTitle").textContent = g.title;
  $("#gmPath").textContent = g.path;
  const srcNames = { steam: "Steam", gog: "GOG", epic: "Epic Games", ubisoft: "Ubisoft Connect", itch: "itch.io", xbox: "Game Pass / Microsoft Store", registry: "Установлена в Windows", folder: "Папка поиска", manual: "Добавлена вручную", russified: "Переводилась в программе" };
  $("#gmChips").innerHTML = [`<span class="chip ${g.supported ? "accent" : ""}">${icon("gamepad")}${esc(g.engine_title || "Движок не определён")}</span>`]
    .concat((g.sources || []).map((x) => `<span class="chip">${esc(srcNames[x] || x)}</span>`)).join("");

  const st = [];
  if (g.russified && g.intact === false) {
    st.push(["warn", "alert", "Перевод слетел", "Игра обновилась или Steam проверил целостность файлов. Нажмите «Переустановить перевод» — готовые строки возьмутся из памяти, переведутся только новые."]);
  } else if (g.russified) {
    const lines = g.total ? `Переведено ${g.translated ?? "?"} из ${g.total} строк` : "Игра русифицирована";
    const parts = [g.translator, g.date].filter(Boolean).join(" · ");
    st.push(["ok", "check-circle", g.from_package ? "Установлен перевод Kotodama" : "Игра на русском", lines + (parts ? " · " + parts : "")]);
  } else if (g.supported) {
    st.push(["info", "info", "Можно русифицировать", "Движок поддерживается: текст переведётся файлами, программа во время игры не нужна."]);
  } else {
    const why = (g.sources || []).includes("xbox") ? "Файлы игр Game Pass / Microsoft Store защищены." : "Этот движок пока не переводится файлами.";
    st.push(["info", "live", "Только живой перевод", why + " Играйте с оверлеем: перевод появится поверх игры."]);
  }
  if (g.live) st.push(["live", "live", `Допереведено на лету: ${g.live}`, "Столько строк не нашлось при русификации — их перевела живая «доводка». Они войдут в архив-русификатор и в словарь при следующей русификации. «Полнота перевода» покажет, где они лежат в игре."]);
  $("#gmState").innerHTML = st.map(([c, i, t, d]) => `<div class="state-box ${c}">${icon(i)}<div><b>${esc(t)}</b><span class="muted">${esc(d)}</span></div></div>`).join("");

  const aesBox = $("#gmAesBox");
  if (aesBox) {
    const needsAes = ["unreal", "godot"].includes(g.engine);
    aesBox.classList.toggle("hidden", !needsAes);
    if (needsAes && $("#gmAesInput")) {
      $("#gmAesInput").value = "";
      api().get_game_aes_key(g.path).then(kr => {
        if (kr && kr.ok && $("#gmAesInput")) $("#gmAesInput").value = kr.key || "";
      });
      if ($("#gmAesSave")) {
        $("#gmAesSave").onclick = async () => {
          const val = $("#gmAesInput").value.trim();
          const sr = await api().save_game_aes_key(g.path, val);
          toast(sr && sr.ok ? sr.message : ((sr && sr.error) || "Ошибка"), !(sr && sr.ok));
        };
      }
    }
  }

  const acts = [];
  if (g.russified && g.intact === false) acts.push(["primary", "refresh", "Переустановить перевод", "reapply"]);
  else if (!g.russified && g.supported) acts.push(["primary", "globe", "Русифицировать", "russify"]);
  if (g.russified && g.intact !== false) acts.push(["primary", "play", "Играть", "play"]);
  else acts.push(["", "play", "Играть", "play"]);
  if (g.russified || g.total) {
    acts.push(["accent", "pen", "Уточнить перевод", "untranslated"]);
    acts.push(["", "gamepad", "Имена и пол", "characters"]);
  }
  if (g.supported || g.russified) {
    acts.push(["", "pen", "Шрифты (□□□)", "fix_font"]);
    acts.push(["", "layers", "+ В очередь", "add_queue"]);
  }
  if (!g.supported) acts.push(["", "live", "Живой перевод", "live"]);
  if (g.russified && !g.from_package) acts.push(["", "package", "Создать файл перевода (Kotodama)", "export"]);
  if (g.russified) acts.push(["ghost", "undo", "Откатить", "restore"]);
  if (g.russified || g.total) {
    acts.push(["ghost", "refresh", "Перевести с нуля", "translate_from_scratch"]);
    acts.push(["ghost danger", "trash", "Удалить перевод", "delete_translation"]);
  }
  $("#gmActions").innerHTML = acts.map(([k, i, t, a]) => `<button class="btn ${k}" data-act="${a}">${icon(i)}${esc(t)}</button>`).join("");
  const links = [["folder-open", "Открыть папку", "folder"]];
  if (g.russified && g.engine === "unity") links.push(["link", "Ярлык на рабочий стол", "shortcut"]);
  if (g.engine === "unity" && (g.russified || g.live)) links.push(["search", "Полнота перевода", "coverage"]);
  if (g.russified) links.push(["copy", "Скопировать отчёт о переводе", "trreport"]);
  if (g.russified || g.total) {
    links.push(["database", "Таблица перевода", "table"]);
    links.push(["pen", "Загрузить исправления", "tableimport"]);
  }

  links.push(["image", "Сменить обложку", "cover"]);
  if (g.cover_custom) links.push(["undo", "Обычная обложка", "cover_reset"]);
  if (g.hidden) {
    links.push(["eye", "Вернуть в список", "unhide"]);
    if ((g.sources || []).length === 1 && g.sources[0] === "manual") links.push(["trash", "Забыть папку", "forget"]);
  } else links.push(["eye-off", "Скрыть", "hide"]);
  $("#gmLinks").innerHTML = links.map(([i, t, a]) => `<button class="btn ghost sm" data-act="${a}">${icon(i)}${esc(t)}</button>`).join("");
  $$("#gameModal [data-act]").forEach((b) => b.addEventListener("click", () => gameAction(b.dataset.act, g)));
  m.classList.remove("hidden");
}

async function gameAction(act, g) {
  const close = () => $("#gameModal").classList.add("hidden");
  if (act === "untranslated") {
    close();
    openUntranslated(g.path);
  } else if (act === "characters") {
    close();
    openCharacters(g.path);
  } else if (act === "fix_font") {
    close();
    const r = await api().font_fix(g.path);
    if (r && r.ok) toast(r.message || "Шрифт успешно внедрён!");
    else toast((r && r.error) || "Ошибка внедрения шрифта", true);
  } else if (act === "add_queue") {
    const qOpts = {
      mode: S.mode,
      local_model: S.preset || "",
      local_gpu: $("#useGpu") ? $("#useGpu").checked : true,
      cloud_provider: S.provider || "gemini",
      cloud_base_url: $("#cloudUrl") ? $("#cloudUrl").value.trim() : "",
      cloud_model: $("#cloudModel") ? $("#cloudModel").value.trim() : "",
      styles: S.styles || [],
      backup_saves: $("#setSaveBackup") ? $("#setSaveBackup").checked : true,
      install_urm: $("#setInstallUrm") ? $("#setInstallUrm").checked : true,
      auto_font: $("#setAutoFont") ? $("#setAutoFont").checked : true,
    };
    const r = await api().queue_add(g.path, S.mode, qOpts);
    if (r && r.ok) {
      toast("Игра добавлена в очередь русификации!");
      updateQueueBadge();
    } else {
      toast((r && r.error) || "Не удалось добавить", true);
    }
  
  } else if (act === "russify" || act === "reapply") {
    close();
    const detected = await detectGame(g.path);
    if (!detected || !S.game || !samePath(S.game.path, g.path)) return;
    showPage("main");
    if (act === "reapply") { S.reuseNext = true; toast("Нажмите «Русифицировать» — готовые строки возьмутся из памяти"); }
  } else if (act === "play") {
    const r = await api().play_game(g.path, g.appid || "");
    if (!r.ok) toast(r.error, true); else toast("Запускаю «" + g.title + "»…");
  } else if (act === "export") {
    close();
    const detected = await detectGame(g.path, true);
    if (!detected || !S.game || !samePath(S.game.path, g.path)) return;
    openExport(g.path);
  } else if (act === "restore") {
    close();
    restoreGame(g.path);
  } else if (act === "delete_translation") {
    close();
    deleteTranslation(g.path);
  } else if (act === "translate_from_scratch") {
    close();
    retranslateGame(g.path);
  } else if (act === "folder") {
    api().open_folder(g.path);
  } else if (act === "shortcut") {
    const r = await api().desktop_shortcut(g.path);
    toast(r.ok ? "Ярлык «" + r.name + "» создан на рабочем столе" : r.error, !r.ok);
  } else if (act === "coverage") {
    close();
    openCoverage(g);
  } else if (act === "trreport") {
    const r = await api().translation_report(g.path);
    if (!r || !r.ok) toast((r && r.error) || "Не получилось собрать отчёт", true);
    else await copyText(r.text, "Отчёт о переводе скопирован — вставьте его в чат");
  } else if (act === "table") {
    const r = await api().table_export(g.path);
    if (!r || !r.ok) toast((r && r.error) || "Таблица не выгружена", true);
    else toast(`Таблица перевода (${r.rows} строк) и словарь терминов (${r.terms}) — в папке ${r.table.replace(/[\\/][^\\/]*$/, "")}. Открываются в Excel`);
  } else if (act === "tableimport") {
    const r = await api().table_import(g.path);
    if (!r || r.cancelled) return;
    if (!r.ok) toast(r.error || "Таблица не загружена", true);
    else toast(r.terms ? `Термины загружены: ${r.terms}. Нажмите «Русифицировать» — они заменятся во всём переводе`
                       : `Исправлено строк: ${r.translations}` + (r.broken ? ` (пропущено с потерянной разметкой: ${r.broken})` : "")
                         + ". Нажмите «Русифицировать» — исправления лягут в игру");
  } else if (act === "live") {
    close();
    showPage("live");
  } else if (act === "hide") {
    await api().library_hide(g.path);
    g.hidden = true;
    close();
    renderGames();
    toast("Игра скрыта — вернуть её можно во вкладке «Скрытые»");
  } else if (act === "unhide") {
    await api().library_unhide(g.path);
    g.hidden = false;
    close();
    renderGames();
    toast("«" + g.title + "» снова в списке");
  } else if (act === "forget") {
    await api().library_forget(g.path);
    S.lib.games = S.lib.games.filter((x) => !samePath(x.path, g.path));
    close();
    renderGames();
    toast("Папка убрана из программы");
  } else if (act === "cover" || act === "cover_reset") {
    const r = await api().library_cover(g.path, act === "cover_reset");
    if (!r.ok) { if (r.error) toast(r.error, true); return; }
    await loadLibrary(false);                       // обычная обложка (Steam или заглушка) — из списка
    openGame(S.lib.games.find((x) => samePath(x.path, g.path)), true);
  }
}

async function renderLibFolders() {
  const folders = await api().library_folders();
  $("#setLibFolders").innerHTML = folders.length ? folders.map((f) => `<div class="folder-item"><span class="mono small">${esc(f)}</span>
    <button class="icon-btn sm" data-rmf="${esc(f)}" title="Убрать">${icon("x")}</button></div>`).join("")
    : '<span class="muted small">Не добавлены.</span>';
  $$("[data-rmf]").forEach((b) => b.addEventListener("click", async () => { await api().library_remove_folder(b.dataset.rmf); renderLibFolders(); }));
}

/* ---------------- живой перевод ---------------- */

function startLivePolling() {
  stopLivePolling();
  const token = S.livePollToken;
  // Await-driven polling: the next tick is scheduled only after the previous
  // overlay_status() settles, so slow calls can never overlap.
  const tick = async () => {
    if (token !== S.livePollToken) return;
    await refreshLive();
    if (token !== S.livePollToken) return;       // page changed while awaiting
    S.liveTimer = setTimeout(tick, 1500);
  };
  tick();
}

function stopLivePolling() {
  S.livePollToken++;
  clearTimeout(S.liveTimer);
  clearInterval(S.liveTimer);
  S.liveTimer = null;
}

async function refreshLive() {
  if (S.liveRefreshing) return;
  S.liveRefreshing = true;
  try {
    await refreshLiveNow();
  } catch (err) {
    console.warn("Kotodama Live:", err);
    if ($("#page-live").classList.contains("active")) {
      const sub = $("#liveSub");
      if (sub) sub.textContent = "Не удалось обновить состояние живого перевода. Повторяю…";
    }
  } finally {
    S.liveRefreshing = false;
  }
}

let liveFeedHtmlCache = null;

async function refreshLiveNow() {
  const st = await api().overlay_status();
  if (!st) return;
  // A slider being dragged has already been applied locally. Keep that pending
  // value until the backend echoes it, otherwise a poll started before the
  // debounce fires would snap the slider back to the old value.
  if (st.settings && S.liveSliderPending) {
    Object.keys(S.liveSliderPending).forEach((key) => {
      const pending = S.liveSliderPending[key];
      if (!pending) return;
      if (st.settings[key] === pending.value) delete S.liveSliderPending[key];
      else st.settings[key] = pending.value;
    });
  }
  S.liveSt = st;
  $("#navLiveDot").classList.toggle("hidden", !st.running);
  if (!$("#page-live").classList.contains("active")) return;
  const on = !!st.running;
  $("#liveHero").classList.toggle("on", on);
  let title = "Живой перевод выключен", sub = "Включите один раз — дальше перевод сам появляется в играх, пока работает значок в трее.";
  if (!st.windows) { title = "Только для Windows"; sub = "Живой перевод использует распознавание текста Windows."; }
  else if (on && st.paused) { title = "Перевод скрыт"; sub = `Нажмите ${(st.settings && st.settings.live_hotkey_toggle) || "Alt+T"} в игре или «Показать перевод».`; }
  else if (on && st.ocr && st.ocr.starting) { title = "Запускается…"; sub = "Готовлю распознавание текста."; }
  else if (on && st.ocr && !st.ocr.ok && st.ocr.code) { title = "Не хватает распознавания текста"; sub = "Без него перевод не появится — см. ниже."; }
  else if (on && st.game) { title = "Переводит"; sub = "Перевод появляется поверх игры, как только текст перестаёт печататься."; }
  else if (on) { title = "Включён — ждёт игру"; sub = "Запустите игру: как только она на экране, перевод появится поверх неё."; }
  $("#liveTitle").textContent = title;
  $("#liveSub").textContent = sub;
  if ($("#livePower")) $("#livePower").setAttribute("aria-pressed", on ? "true" : "false");
  if ($("#livePowerLabel")) $("#livePowerLabel").textContent = on ? "Выключить живой перевод" : "Включить живой перевод";
  $("#liveCount").classList.toggle("hidden", !(on && st.count));
  $("#liveCount").textContent = `переведено фраз: ${st.count || 0}`;

  // пока открыто это окно, игра не на переднем плане — показываем последнюю
  const g = on ? (st.game || st.last_game) : null;
  $("#liveNow").classList.toggle("hidden", !g);
  if (g) {
    $("#liveGame").textContent = (st.game ? "Сейчас: " : "Последняя игра: ") + g.title;
    $("#liveNow .live-dot").classList.toggle("on", !!st.game);
    $("#liveReason").textContent = (g.reason || "") + (g.region ? ` · выбрана область текста (${(st.settings && st.settings.live_hotkey_region) || "Alt+R"} — выбрать заново)` : "");
    $("#livePauseTxt").textContent = st.paused ? "Показать перевод" : "Скрыть перевод";
    $("#liveRegionClear").classList.toggle("hidden", !g.region);
    const info = [];
    if (st.capture === "window") info.push("кадр снимается с окна игры");
    else if (st.capture === "screen") info.push("кадр снимается с экрана" + (st.capture_excluded ? " (перевод в него не попадает)" : ""));
    if (st.ocr && st.ocr.name === "paddle") info.push(`распознавание — нейросеть (${st.ocr.device || "процессор"})`);
    else info.push(st.verify_ru ? "русский текст не трогается (проверка русским распознаванием Windows)"
      : "русский текст узнаётся по приметам");
    const sp = st.speed || {};
    if (sp.ocr_ms) info.push(`распознавание ~${fmtMs(sp.ocr_ms)}`);
    if (sp.translate_ms) info.push(`перевод фразы ~${fmtMs(sp.translate_ms)}`);
    if (sp.shown_ms) info.push(`перевод на экране через ~${fmtMs(sp.shown_ms)} после текста`);
    if (st.deep && st.deep.on) info.push(`надписей на картинках найдено: ${st.deep.found || 0}`);
    $("#liveInfo").textContent = info.join(" · ");
  }
  const busy = on ? (st.busy_hotkeys || []) : [];
  const keyNames = {
    toggle: (st.settings && st.settings.live_hotkey_toggle) || "Alt+T",
    now: (st.settings && st.settings.live_hotkey_now) || "Alt+Y",
    region: (st.settings && st.settings.live_hotkey_region) || "Alt+R",
  };
  $("#liveKeysBusy").classList.toggle("hidden", !busy.length);
  if (busy.length) {
    $("#liveKeysBusy").textContent = `${busy.map((k) => keyNames[k] || k).join(", ")} ${busy.length > 1 ? "заняты" : "занята"} ` +
      "другой программой (например, оверлеем видеокарты AMD или NVIDIA) — эти действия есть в меню значка в трее.";
  }
  $("#liveHint").classList.toggle("hidden", !(on && st.hint));
  if (on && st.hint) {
    $("#liveHintTitle").textContent = st.hint_title || "Подсказка";
    $("#liveHintText").textContent = st.hint;
  }
  const cand = on ? st.candidate : null;
  $("#liveCand").classList.toggle("hidden", !cand);
  if (cand) $("#liveCandTitle").textContent = `Окно «${cand.title}»`;
  const ocr = st.ocr || {};
  const needOcr = on && !ocr.ok && !ocr.starting && ocr.code;
  $("#liveOcr").classList.toggle("hidden", !needOcr);
  if (needOcr) {
    const noLang = ocr.code === "no_language";
    $("#liveOcrTitle").textContent = noLang ? "Нужно распознавание английского текста" : "Распознавание текста не запустилось";
    $("#liveOcrText").textContent = noLang
      ? "Это бесплатный компонент Windows. Установка займёт минуту (нужны права администратора), потом нажмите «Проверить снова»."
      : (ocr.error || "Подробности — в журнале live.log в папке данных программы.");
    $("#liveOcrInstall").classList.toggle("hidden", !noLang);
  }
  if (on && st.translator && st.translator.error) {
    $("#liveSub").textContent = "Переводчик: " + st.translator.error;
  }
  if (on && st.last_error) {
    $("#liveTitle").textContent = "Ошибка живого перевода";
    $("#liveSub").textContent = st.last_error;
  }
  renderLiveSettings();
  const feed = (st.recent || []);
  const feedHtml = feed.length ? feed.map((r) => `<div class="feed-item"><div class="src">${esc(r.src)}</div>${esc(r.tr)}</div>`).join("")
    : '<span class="muted small">Здесь появятся переведённые фразы.</span>';
  if (feedHtml !== liveFeedHtmlCache) {
    liveFeedHtmlCache = feedHtml;
    $("#liveFeed").innerHTML = feedHtml;
  }
}

function fmtMs(ms) {
  return ms < 1000 ? `${ms} мс` : `${(ms / 1000).toFixed(1).replace(".", ",")} с`;
}

function renderLiveSettings() {
  const st = S.liveSt;
  if (!st || !st.settings) return;
  const cfg = st.settings;
  const mode = cfg.live_mode || "auto";
  $$("#liveMode button").forEach((b) => {
    const on = b.dataset.mode === mode;
    b.classList.toggle("active", on);
    b.setAttribute("aria-pressed", on ? "true" : "false");
  });
  const tr = (st.speed || {}).translate_ms;
  const measured = tr && st.translator && st.translator.mode === (mode === "auto" ? st.translator.mode : mode)
    ? ` Сейчас на этом ПК одна новая фраза переводится за ~${fmtMs(tr)}.` : "";
  $("#liveModeHint").textContent = ({
    auto: "Тот же способ, что выбран на вкладке «Русификация». Если он недоступен — машинный.",
    machine: "Самый быстрый (доли секунды на фразу), офлайн и не занимает видеокарту — лучший выбор для экшена и онлайн-игр.",
    cloud: "Переводит лучше машинного; скорость зависит от сервиса и интернета. Нужен ключ на вкладке «Русификация».",
    local: "Качественнее машинного и офлайн, но медленнее: на слабом ПК новая фраза переводится секунды. Перевод всё равно появляется один раз и не подменяется.",
  }[mode] || "") + measured;
  const scale = cfg.live_font_scale || 1, op = cfg.live_opacity || 0.86;
  const scalePct = Math.round(scale * 100), opPct = Math.round(op * 100);
  const setRangeValue = (selector, value, key) => {
    const el = $(selector);
    if (!el) return;
    // Don't fight the focused/dragged slider or an in-flight local change.
    if (document.activeElement === el) return;
    if (S.liveSliderPending && S.liveSliderPending[key]) return;
    if (el.value !== String(value)) el.value = value;
  };
  setRangeValue("#liveScale", scalePct, "live_font_scale");
  setRangeValue("#liveOpacity", opPct, "live_opacity");
  $("#liveScaleVal").textContent = scalePct + "%";
  $("#liveOpacityVal").textContent = opPct + "%";
  $("#livePlate").style.fontSize = (15 * scale).toFixed(1) + "px";
  $("#livePlate").style.background = `rgba(14,16,24,${op})`;
  $("#liveAutostart").checked = !!st.autostart;
  $("#liveDeep").checked = cfg.live_deep !== false;
  const hotkeyFields = [
    ["#liveHotkeyToggle", "live_hotkey_toggle", "Alt+T"],
    ["#liveHotkeyNow", "live_hotkey_now", "Alt+Y"],
    ["#liveHotkeyRegion", "live_hotkey_region", "Alt+R"],
  ];
  for (const [selector, key, fallback] of hotkeyFields) {
    const el = $(selector);
    if (el && document.activeElement !== el && !S.liveHotkeysDirty) el.value = cfg[key] || fallback;
  }
  if ($("#liveGameToggleHint")) $("#liveGameToggleHint").textContent = cfg.live_hotkey_toggle || "Alt+T";
  // Rebuild a path list only when its data actually changed. Polling every
  // 1.5 s must not replace the buttons under the user's focus or re-bind them.
  const renderPathList = (selector, items, key) => {
    const box = $(selector);
    if (!box) return;
    const listItems = Array.isArray(items) ? items : [];
    const signature = JSON.stringify(listItems);
    if (box.dataset.liveListSignature === signature) return;
    box.dataset.liveListSignature = signature;
    box.innerHTML = listItems.length ? listItems.map((p) => `<div class="folder-item"><span class="mono small">${esc(p)}</span>
      <button class="icon-btn sm" data-rm-live="${key}" data-path="${esc(p)}" title="Убрать">${icon("x")}</button></div>`).join("")
      : '<span class="muted small">Пусто.</span>';
    box.querySelectorAll("[data-rm-live]").forEach((b) => b.addEventListener("click", async () => {
      const liveCfg = S.liveSt && S.liveSt.settings;
      if (!liveCfg) return;
      const listKey = b.dataset.rmLive;
      const next = (liveCfg[listKey] || []).filter((p) => p !== b.dataset.path);
      try {
        const r = await api().overlay_settings({ [listKey]: next });
        if (r && r.ok === false) throw new Error((r && r.error) || "Не удалось сохранить список");
        // Use the freshest status object: a poll may have replaced it while we waited.
        const latestCfg = S.liveSt && S.liveSt.settings;
        if (latestCfg) latestCfg[listKey] = next;
        renderLiveSettings();
      } catch (err) {
        toast("Не удалось сохранить список: " + (err && err.message ? err.message : err), true);
      }
    }));
  };
  renderPathList("#liveAlways", cfg.live_always || [], "live_always");
  renderPathList("#liveNever", cfg.live_never || [], "live_never");
}

function applyLiveHotkeyValues(values) {
  const fields = {
    toggle: ["#liveHotkeyToggle", "live_hotkey_toggle"],
    now: ["#liveHotkeyNow", "live_hotkey_now"],
    region: ["#liveHotkeyRegion", "live_hotkey_region"],
  };
  for (const action of Object.keys(fields)) {
    const [selector, key] = fields[action];
    const el = $(selector);
    if (el && values[action]) el.value = values[action];
    if (S.liveSt && S.liveSt.settings && values[action]) S.liveSt.settings[key] = values[action];
    if (S.init && S.init.settings && values[action]) S.init.settings[key] = values[action];
  }
  if ($("#liveGameToggleHint") && values.toggle) $("#liveGameToggleHint").textContent = values.toggle;
}

async function saveLiveHotkeys(values = null) {
  const msg = $("#liveHotkeysMsg");
  const payload = values || {
    toggle: ($("#liveHotkeyToggle") && $("#liveHotkeyToggle").value || "").trim(),
    now: ($("#liveHotkeyNow") && $("#liveHotkeyNow").value || "").trim(),
    region: ($("#liveHotkeyRegion") && $("#liveHotkeyRegion").value || "").trim(),
  };
  try {
    const r = await api().overlay_hotkeys_set(payload);
    if (!r || !r.ok) throw new Error((r && r.error) || "Не удалось сохранить сочетания клавиш");
    const canonical = r.hotkeys || payload;
    applyLiveHotkeyValues(canonical);
    S.liveHotkeysDirty = false;
    if (msg) msg.textContent = r.restarted ? "Сохранено. Живой перевод перезапущен." : "Сохранено.";
    toast("Сочетания горячих клавиш сохранены" + (r.restarted ? " — живой перевод перезапущен." : "."));
    if (S.liveSt && S.liveSt.running) await refreshLive();
    return true;
  } catch (err) {
    const text = err && err.message ? err.message : String(err);
    if (msg) msg.textContent = "Не удалось сохранить: " + text;
    toast("Не удалось сохранить сочетания клавиш: " + text, true);
    return false;
  }
}

/* ---------------- установка архива ---------------- */

async function openImport(path) {
  try {
    const r = await api().import_open(path || "");
    if (!r || !r.ok) { if (r && r.error) toast(r.error, true); return; }
    S.imp = { path: r.path, game: r.game };
    $("#imInfo").innerHTML = `<b>${esc(r.title)}</b> · ${esc(r.engine)}` + (r.total ? ` · переведено ${esc(r.translated)} из ${esc(r.total)} строк` : "") +
      (r.translator ? ` · ${esc(r.translator)}` : "") + (r.created ? `<br><span class="small">создан ${esc(r.created)}</span>` : "");
    $("#imGame").textContent = r.game || "Игра не найдена — укажите папку";
    setImportCheck(!!r.game, r.exact, r.game ? r.check : "Нажмите «Изменить…» и выберите папку игры (где её .exe).");
    $("#imProgress").classList.add("hidden");
    $("#imMsgs").innerHTML = "";
    $("#imGo").classList.remove("hidden");
    $("#importModal").classList.remove("hidden");
  } catch (err) {
    toast("Не удалось открыть архив перевода: " + (err && err.message ? err.message : err), true);
  }
}

function setImportCheck(ok, exact, text) {
  const el = $("#imCheck");
  el.textContent = text || "";
  el.style.color = ok ? (exact ? "var(--ok)" : "var(--warn)") : "var(--danger)";
  $("#imGo").disabled = !ok || S.busy;
}

async function runImport() {
  if (!S.imp || !S.imp.game) return;
  const r = await api().import_install(S.imp.path, S.imp.game);
  if (!r.ok) return toast(r.error, true);
  S.busy = true;
  $("#imGo").disabled = true;
  const box = $("#imProgress");
  box.classList.remove("hidden");
  box.querySelector(".bar").classList.add("indeterminate");
  box.querySelector(".dl-text").textContent = "Установка…";
}

function onImportProgress(ev) {
  const box = $("#imProgress");
  const bar = box.querySelector(".bar");
  if (ev.fraction != null) { bar.classList.remove("indeterminate"); bar.querySelector(".bar-fill").style.width = (ev.fraction * 100).toFixed(1) + "%"; }
  box.querySelector(".dl-text").textContent = ev.message || "";
}

async function onImportDone(ev) {
  S.busy = false;
  $("#importModal").classList.remove("hidden");
  $("#imProgress").classList.add("hidden");
  updateRunState();
  if (!ev.ok) {
    $("#imGo").disabled = false;
    $("#imMsgs").innerHTML = `<div class="msg e">${icon("x-circle")}<span>${esc(ev.error)}</span></div>`;
    return;
  }
  $("#imGo").classList.add("hidden");
  $("#imMsgs").innerHTML = [`<div class="msg n">${icon("check-circle")}<span>Готово! Перевод Kotodama установлен — запускайте игру.</span></div>`]
    .concat((ev.notes || []).map((m) => `<div class="msg w">${icon("alert")}<span>${esc(m)}</span></div>`)).join("");
  toast("Перевод Kotodama установлен");
  // игра с установленным архивом становится выбранной и на главной — там сразу есть «Откатить»
  if (!S.game || !samePath(S.game.path, ev.game) || !S.game.russified) {
    detectGame(ev.game, true, { background: true });
  }
}

/* ---------------- архив-русификатор ---------------- */

async function openExport(expectedPath = null) {
  try {
    const g = S.game || (S.lib && S.lib.current);
    if (!g) return toast("Сначала выберите игру!", true);
    if (expectedPath && !samePath(g.path, expectedPath)) return;
    const d = await api().export_defaults();
    const current = S.game || (S.lib && S.lib.current);
    if (!current || !samePath(current.path, g.path)) return;
    S.exportTargetPath = g.path;
    $("#exportGame").textContent = "«" + g.name + "»";
    if (d && d.dir) $("#exportDir").textContent = d.dir;
    if ($("#exportCredit")) $("#exportCredit").checked = (d && d.credit != null) ? d.credit : true;
    $("#exportProgress").classList.add("hidden");
    $("#exportDone").classList.add("hidden");
    $("#exportMsgs").innerHTML = "";
    $("#exportGo").disabled = false;
    $("#exportGo").classList.remove("hidden");
    $("#exportModal").classList.remove("hidden");
  } catch (err) {
    toast("Не удалось открыть окно экспорта: " + (err && err.message ? err.message : err), true);
  }
}

async function runExport() {
  const g = S.game || (S.lib && S.lib.current);
  if (!g) return toast("Игра не выбрана", true);
  const exportPath = S.exportTargetPath || "";
  if (!exportPath || !samePath(g.path, exportPath)) {
    return toast("Выбранная игра изменилась — откройте окно экспорта заново.", true);
  }
  const author = ($("#exportAuthor") && $("#exportAuthor").value.trim()) || "First_Unknown";
  const incFonts = $("#exportIncFonts") ? $("#exportIncFonts").checked : true;
  const targetDir = ($("#exportDir") && $("#exportDir").textContent.trim()) || null;
  const showCredit = $("#exportCredit") ? $("#exportCredit").checked : true;
  
  $("#exportGo").disabled = true;
  $("#exportDone").classList.add("hidden");
  $("#exportMsgs").innerHTML = "";
  const box = $("#exportProgress");
  box.classList.remove("hidden");
  box.querySelector(".bar").classList.add("indeterminate");
  box.querySelector(".dl-text").textContent = "Сборка файлов перевода Kotodama в автономный ZIP-архив…";

  try {
    const r = await api().export_standalone_patch(exportPath, "zip", author, incFonts, targetDir, showCredit);
    box.classList.add("hidden");
    $("#exportGo").disabled = false;
    if (!r || !r.ok) {
      $("#exportMsgs").innerHTML = `<div class="msg e">${icon("x-circle")}<span>${esc((r && r.error) || "Ошибка сборки патча")}</span></div>`;
      return toast((r && r.error) || "Ошибка сборки патча", true);
    }
    S.exportPath = r.path;
    $("#exportName").textContent = r.filename;
    $("#exportMeta").textContent = `${size(r.size)} · файлов: ${r.files_count} · сохранён в ${r.path.replace(/[\\/][^\\/]*$/, "")}`;
    $("#exportDone").classList.remove("hidden");
    $("#exportGo").classList.add("hidden");
    toast(r.message || "Автономный патч успешно собран!");
  } catch (err) {
    box.classList.add("hidden");
    $("#exportGo").disabled = false;
    $("#exportMsgs").innerHTML = `<div class="msg e">${icon("x-circle")}<span>${esc(String(err))}</span></div>`;
    toast("Ошибка сборки патча: " + err, true);
  }
}

function onExportProgress(ev) {
  const box = $("#exportProgress");
  const bar = box.querySelector(".bar");
  if (ev.fraction != null) {
    bar.classList.remove("indeterminate");
    bar.querySelector(".bar-fill").style.width = (ev.fraction * 100).toFixed(1) + "%";
  } else bar.classList.add("indeterminate");
  box.querySelector(".dl-text").textContent = ev.message || "";
}

function onExportDone(ev) {
  S.busy = false;
  updateRunState();
  $("#exportModal").classList.remove("hidden");     // окно могли закрыть, пока шла сборка — результат важен
  $("#exportProgress").classList.add("hidden");
  $("#exportGo").disabled = false;
  if (!ev.ok) {
    $("#exportMsgs").innerHTML = `<div class="msg e">${icon("x-circle")}<span>${esc(ev.error)}</span></div>`;
    return;
  }
  S.exportPath = ev.path;
  $("#exportName").textContent = ev.name;
  $("#exportMeta").textContent = `${size(ev.size)} · сохранён в ${ev.path.replace(/[\\/][^\\/]*$/, "")}`;
  $("#exportDone").classList.remove("hidden");
  $("#exportGo").classList.add("hidden");
  $("#exportMsgs").innerHTML = (ev.notes || []).map((m) => `<div class="msg w">${icon("alert")}<span>${esc(m)}</span></div>`).join("");
  toast("Архив перевода Kotodama готов");
}



/* Отчёт об ошибке: Python собирает markdown (версия, система, игра, хвост журнала — без ключей
   и личных путей), здесь он только кладётся в буфер обмена. */
async function copyReport(e) {
  const btn = e.currentTarget;
  btn.disabled = true;
  try {
    const r = await api().bug_report();
    if (!r || !r.ok) { toast((r && r.error) || "Не получилось собрать отчёт — откройте журнал в папке данных", true); return; }
    await copyText(r.text, "Отчёт скопирован — вставьте его в сообщение на GitHub или в Telegram");
  } catch (err) {
    toast("Не получилось собрать отчёт: " + err, true);
  } finally {
    btn.disabled = false;
  }
}

/* ---------------- мелочи ---------------- */

// Выбор из двух действий: "main" | "alt"; закрыли окно — null
function choiceBox(title, text, altLabel, mainLabel) {
  return new Promise((resolve) => {
    const m = $("#choiceModal");
    $("#choiceTitle").textContent = title;
    $("#choiceText").textContent = text;
    for (const [id, label, value] of [["#choiceAlt", altLabel, "alt"], ["#choiceMain", mainLabel, "main"]]) {
      const old = $(id);
      const b = old.cloneNode(false);
      b.textContent = label;
      old.replaceWith(b);
      b.addEventListener("click", () => { m.classList.add("hidden"); done(value); });
    }
    let settled = false;
    const done = (v) => { if (!settled) { settled = true; resolve(v); } };
    const watch = new MutationObserver(() => { if (m.classList.contains("hidden")) { watch.disconnect(); done(null); } });
    watch.observe(m, { attributes: true, attributeFilter: ["class"] });
    m.classList.remove("hidden");
  });
}

function confirmBox(title, text, onOk) {
  $("#confirmTitle").textContent = title;
  $("#confirmText").textContent = text;
  const m = $("#confirmModal");
  m.classList.remove("hidden");
  const ok = $("#confirmOk");
  // Replace the button before attaching a new listener: cloning the old element
  // drops all previous listeners and avoids executing a stale confirmation twice.
  const fresh = ok.cloneNode(true);
  ok.replaceWith(fresh);
  fresh.addEventListener("click", () => { m.classList.add("hidden"); onOk(); }, { once: true });
}

function openTrayClosePrompt() {
  const m = $("#trayCloseModal");
  if (!m || !m.classList.contains("hidden")) return;
  const busy = !!(S.running || S.busy);
  const running = $("#trayCloseRunning");
  if (running) {
    running.textContent = busy
      ? "Сейчас выполняется задача. Если закрыть программу, она прервётся. В трее работа продолжится."
      : "";
    running.classList.toggle("hidden", !busy);
  }
  const remember = $("#trayCloseRemember");
  if (remember) remember.checked = false;
  m.classList.remove("hidden");
  const primary = $("#trayCloseTray");
  if (primary) setTimeout(() => primary.focus(), 20);
}
window.onCloseRequested = openTrayClosePrompt;

async function resolveTrayClose(choice) {
  const m = $("#trayCloseModal");
  if (!m || m.classList.contains("hidden") || (choice !== "tray" && choice !== "exit")) return;
  const remember = $("#trayCloseRemember") && $("#trayCloseRemember").checked;
  m.classList.add("hidden");
  if (remember) {
    try {
      await api().save_settings({ close_behavior: choice });
      if (S.init && S.init.settings) S.init.settings.close_behavior = choice;
      if ($("#setCloseBehavior")) $("#setCloseBehavior").value = choice;
    } catch (e) {}
  }
  try { await api().close_action(choice); }
  catch (e) { toast("Не удалось выполнить действие: " + e, true); }
}

let toastTimer = null;
function toast(text, isError = false) {
  const t = $("#toast");
  if (!t) return;
  const isErr = isError === true || isError === "err" || isError === "error";
  const isWarn = isError === "warn";
  t.textContent = text;
  t.className = "toast" + (isErr ? " err" : isWarn ? " warn" : "");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.add("hidden"), isErr ? 6000 : isWarn ? 4500 : 3000);
}

async function copyText(text, done = "") {
  try { await navigator.clipboard.writeText(text); }
  catch (e) {
    const ta = document.createElement("textarea");
    ta.value = text; document.body.appendChild(ta); ta.select();
    document.execCommand("copy"); ta.remove();
  }
  toast(done || "Скопировано: " + text);
}

/* ---------------- полнота перевода (Unity) ---------------- */

async function openCoverage(g) {
  S.cov = { game: g, file: "" };
  $("#covGame").textContent = "«" + g.title + "»";
  $("#covProgress").classList.add("hidden");
  $("#covGo").disabled = false;
  $("#covBody").innerHTML = "";
  $("#covModal").classList.remove("hidden");
  const r = await api().coverage_last(g.path);
  renderCoverage(r.report, r.missed);
}

function renderCoverage(rep, missed) {
  const box = $("#covBody");
  $("#covOpen").classList.toggle("hidden", !(rep && rep.file));
  if (rep && rep.file) S.cov.file = rep.file;
  if (!rep) {
    box.innerHTML = missed
      ? `<div class="msg n">${icon("info")}<span>Во время игры найдено строк, которых не было в словаре: <b>${esc(missed)}</b>. Нажмите «Проверить» — программа найдёт, где каждая лежит в файлах игры (займёт столько же, сколько русификация).</span></div>`
      : `<div class="msg n">${icon("info")}<span>Пока пусто: во время игры живому переводу ещё ничего не досталось. Поиграйте с русификацией (живой перевод включается сам) и зайдите сюда снова — здесь появится всё, что игра показала, а заранее найдено не было.</span></div>`;
    return;
  }
  if (!rep.total) {
    box.innerHTML = `<div class="msg n">${icon("check-circle")}<span>Всё, что игра показала во время игры, было в словаре — пропусков нет (${esc(rep.date)}).</span></div>`;
    return;
  }
  const items = rep.items || [];
  const kinds = rep.kinds || {};
  const sum = Object.keys(kinds).filter((k) => rep.counts[k])
    .map((k) => `<span class="chip">${esc(kinds[k].title)}: ${esc(rep.counts[k])}</span>`).join("");
  let html = `<div class="muted small">Проверено ${esc(rep.date)}. Строк, которых не было в словаре: <b>${esc(rep.total)}</b>.</div><div class="cov-sum">${sum}</div>`;
  for (const k of Object.keys(kinds)) {
    const group = items.filter((m) => m.kind === k);
    if (!group.length) continue;
    const shown = group.slice(0, 150);
    html += `<div class="cov-group ${k}"><h3>${esc(kinds[k].title)}<span class="chip">${group.length}</span></h3>
      <div class="muted small">${esc(kinds[k].about)}</div>
      ${shown.map((m) => `<div class="cov-item"><div class="t">${esc(m.text)}</div>${m.where ? `<div class="w">где: ${esc(m.where)}</div>` : ""}${m.note ? `<div class="w">${esc(m.note)}</div>` : ""}</div>`).join("")}
      ${group.length > shown.length ? `<div class="muted small">…и ещё ${group.length - shown.length} — все в отчёте.</div>` : ""}</div>`;
  }
  box.innerHTML = html;
}

function onCoverageProgress(ev) {
  const box = $("#covProgress");
  const bar = box.querySelector(".bar");
  box.classList.remove("hidden");
  if (ev.fraction != null) {
    bar.classList.remove("indeterminate");
    bar.querySelector(".bar-fill").style.width = (ev.fraction * 100).toFixed(1) + "%";
  } else bar.classList.add("indeterminate");
  box.querySelector(".dl-text").textContent = ev.message || "";
}

function onCoverageDone(ev) {
  $("#covProgress").classList.add("hidden");
  $("#covGo").disabled = false;
  if (!S.cov) return;
  $("#covModal").classList.remove("hidden");
  if (!ev.ok) {
    $("#covBody").innerHTML = `<div class="msg e">${icon("x-circle")}<span>${esc(ev.error)}</span></div>`;
    return;
  }
  renderCoverage(ev.report, ev.report ? ev.report.total : 0);
}

$("#covGo").addEventListener("click", async () => {
  if (!S.cov) return;
  const goBtn = $("#covGo");
  goBtn.disabled = true;
  onCoverageProgress({ message: "Читаю файлы игры…", fraction: null });
  try {
    const r = await api().coverage_check(S.cov.game.path);
    if (!r || !r.ok) {
      $("#covProgress").classList.add("hidden");
      goBtn.disabled = false;
      return toast((r && r.error) || "Ошибка проверки", true);
    }
    if (r.report) {
      onCoverageDone({ ok: true, report: r.report });
    }
  } catch (err) {
    $("#covProgress").classList.add("hidden");
    goBtn.disabled = false;
    toast("Ошибка проверки: " + err, true);
  }
});
$("#covOpen").addEventListener("click", () => { if (S.cov && S.cov.file) api().open_file(S.cov.file); });



/* ---------------- уточнение непереведённых строк ---------------- */
var currentUntranslatedGame = null;
var currentUntranslatedEntries = [];
var untranslatedLoadSeq = 0;
var untranslatedSaveSeq = 0;
var untranslatedSaveButtonHtml = "";
var untranslatedSaving = false;

function updateUntransStats() {
  const inputs = document.querySelectorAll("#untranslatedList .untrans-textarea");
  let filled = 0;
  inputs.forEach(inp => { if ((inp.value || "").trim()) filled++; });
  const total = currentUntranslatedEntries.length;
  const statTot = document.querySelector("#untransStatTotal");
  const statFill = document.querySelector("#untransStatFilled");
  if (statTot) statTot.textContent = "Всего: " + total;
  if (statFill) statFill.textContent = "Переведено: " + filled + " из " + total;
}

function filterUntransCards(query) {
  const q = (query || "").toLowerCase().trim();
  const cards = document.querySelectorAll("#untranslatedList .untrans-card");
  cards.forEach(card => {
    const src = (card.dataset.source || "").toLowerCase();
    const id = (card.dataset.id || "").toLowerCase();
    const match = !q || src.includes(q) || id.includes(q);
    card.classList.toggle("hidden", !match);
  });
}

async function openUntranslated(gamePath) {
  // Each open is a new generation. A response for an older game must never
  // replace the list (or the path the Save button will write to).
  const token = ++untranslatedLoadSeq;
  const isCurrent = () => token === untranslatedLoadSeq;
  currentUntranslatedGame = gamePath;
  currentUntranslatedEntries = [];
  var m = document.querySelector("#untranslatedModal");
  var list = document.querySelector("#untranslatedList");
  var searchInput = document.querySelector("#untransSearch");
  var saveButton = document.querySelector("#untranslatedSave");
  if (searchInput) searchInput.value = "";
  if (!m || !list) {
    console.error("Untranslated modal not found in DOM");
    return;
  }
  if (saveButton) {
    saveButton.classList.add("hidden");
    // A save from the previously shown list may still be running. Keep its
    // busy state; the save handler reloads this view once it settles.
    if (!untranslatedSaving) {
      saveButton.disabled = false;
      if (untranslatedSaveButtonHtml) saveButton.innerHTML = untranslatedSaveButtonHtml;
    }
  }
  list.innerHTML = '<div class="muted small" style="padding: 32px; text-align: center;"><span class="i" data-icon="refresh"></span> Загрузка непереведённых строк...</div>';
  paintIcons();
  m.classList.remove("hidden");

  try {
    var r = await api().get_untranslated(gamePath);
    if (!isCurrent()) return;
    if (!r || !r.ok) {
      currentUntranslatedGame = null;
      if (saveButton) saveButton.classList.add("hidden");
      list.innerHTML = '<div class="msg e" style="margin: 16px;"><span>' + esc((r && r.error) || "Не удалось загрузить строки проекта") + '</span></div>';
      return;
    }

    var entries = r.entries || [];
    currentUntranslatedEntries = entries;
    if (!entries.length) {
      list.innerHTML = '<div class="msg ok" style="margin: 16px;"><span>Все строки переведены! Пропущенных или проблемных мест не найдено.</span></div>';
      if (saveButton) saveButton.classList.add("hidden");
      var sub = document.querySelector("#untranslatedSub");
      if (sub) sub.textContent = "Игра: " + (r.game_name || "") + " — все строки русифицированы.";
      updateUntransStats();
      return;
    }

    if (saveButton && !untranslatedSaving) saveButton.classList.remove("hidden");

    var sub = document.querySelector("#untranslatedSub");
    if (sub) {
      sub.textContent = "Игра: " + (r.game_name || "") + " · Найдено " + entries.length + " пропущенных строк:";
    }

    var html = "";
    for (var i = 0; i < entries.length; i++) {
      var e = entries[i];
      var srcText = e.source || "";
      var trText = e.translation || "";
      var tagKey = e.target_key || e.id || ("#" + (i + 1));
      html += '<div class="untrans-card" data-id="' + esc(e.id || "") + '" data-source="' + esc(srcText) + '">';
      html += '  <div class="untrans-meta">';
      html += '    <span><b>#' + (i + 1) + '</b> (' + esc(e.kind || "текст") + ')</span>';
      html += '    <span class="mono small muted">' + esc(tagKey) + '</span>';
      html += '  </div>';
      html += '  <div class="untrans-source">' + esc(srcText) + '</div>';
      html += '  <div class="untrans-input-row">';
      html += '    <textarea class="untrans-textarea" data-id="' + esc(e.id || "") + '" placeholder="Введите русский перевод..." spellcheck="false">' + esc(trText) + '</textarea>';
      html += '    <div class="untrans-actions-row">';
      html += '      <button type="button" class="untrans-btn-copy" title="Скопировать оригинальный текст в буфер"><span class="i">' + svg("copy") + '</span> Скопировать оригинал</button>';
      html += '      <button type="button" class="untrans-btn-use-orig" title="Вставить оригинальный текст в поле перевода"><span class="i">' + svg("undo") + '</span> Оставить оригинал</button>';
      html += '    </div>';
      html += '  </div>';
      html += '</div>';
    }
    list.innerHTML = html;
    updateUntransStats();

    // Event listeners
    list.querySelectorAll(".untrans-textarea").forEach(tx => {
      tx.addEventListener("input", updateUntransStats);
      tx.addEventListener("keydown", (ev) => {
        if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) {
          ev.preventDefault();
          const b = document.querySelector("#untranslatedSave");
          if (b && !b.disabled) b.click();
        }
      });
    });

    list.querySelectorAll(".untrans-btn-copy").forEach(btn => {
      btn.addEventListener("click", async () => {
        const card = btn.closest(".untrans-card");
        if (!card) return;
        const src = card.dataset.source || "";
        await copyText(src);
        const origHtml = btn.innerHTML;
        btn.innerHTML = '<span class="i">' + svg("check") + '</span> Скопировано!';
        btn.style.color = "var(--ok)";
        toast("Оригинальный текст скопирован в буфер");
        setTimeout(() => {
          btn.innerHTML = origHtml;
          btn.style.color = "";
        }, 1500);
      });
    });

    list.querySelectorAll(".untrans-btn-use-orig").forEach(btn => {
      btn.addEventListener("click", () => {
        const card = btn.closest(".untrans-card");
        if (!card) return;
        const tx = card.querySelector(".untrans-textarea");
        if (tx) {
          tx.value = card.dataset.source || "";
          updateUntransStats();
          tx.focus();
        }
      });
    });

  } catch (err) {
    if (!isCurrent()) return;
    currentUntranslatedGame = null;
    if (saveButton) saveButton.classList.add("hidden");
    list.innerHTML = '<div class="msg e" style="margin: 16px;"><span>Ошибка: ' + esc(String(err)) + '</span></div>';
  }
}

// Live search in untranslated modal
var untransSearch = document.querySelector("#untransSearch");
if (untransSearch) {
  untransSearch.addEventListener("input", (ev) => {
    filterUntransCards(ev.target.value);
  });
}

// Batch fill with original
var untransFillOrig = document.querySelector("#untransFillOrig");
if (untransFillOrig) {
  untransFillOrig.addEventListener("click", () => {
    const cards = document.querySelectorAll("#untranslatedList .untrans-card");
    let changed = 0;
    cards.forEach(card => {
      const tx = card.querySelector(".untrans-textarea");
      if (tx && !(tx.value || "").trim()) {
        tx.value = card.dataset.source || "";
        changed++;
      }
    });
    updateUntransStats();
    toast("Заполнено оригинальным текстом строк: " + changed);
  });
}

var resBtn = document.querySelector("#resUntranslated");
if (resBtn) {
  resBtn.addEventListener("click", function() {
    if (S.game && S.game.path) openUntranslated(S.game.path);
  });
}

var saveBtn = document.querySelector("#untranslatedSave");
if (saveBtn) {
  untranslatedSaveButtonHtml = saveBtn.innerHTML;
  saveBtn.addEventListener("click", async function() {
    if (!currentUntranslatedGame) return;
    if (untranslatedSaving) return;
    // Bind this save to the list and the game path that are on screen now.
    var targetPath = currentUntranslatedGame;
    var viewToken = untranslatedLoadSeq;
    var saveToken = ++untranslatedSaveSeq;
    var viewIsCurrent = () => viewToken === untranslatedLoadSeq && samePath(currentUntranslatedGame || "", targetPath);
    var inputs = document.querySelectorAll("#untranslatedList .untrans-textarea");
    var updates = [];
    inputs.forEach(function(inp) {
      var tr = (inp.value || "").trim();
      if (tr) {
        updates.push({ id: inp.dataset.id, translation: tr });
      }
    });

    if (!updates.length) {
      toast("Вы не ввели перевод ни для одной строки", true);
      return;
    }

    var b = saveBtn;
    var origTxt = untranslatedSaveButtonHtml || b.innerHTML;
    untranslatedSaving = true;
    b.disabled = true;
    b.innerHTML = '<span class="i">' + svg("refresh") + '</span> Сохраняю и применяю к игре...';

    try {
      var r = await api().save_manual_translations(targetPath, updates);
      if (saveToken !== untranslatedSaveSeq || !viewIsCurrent()) return;
      if (r && r.ok) {
        const appliedCnt = r.applied ?? r.entries_applied ?? 0;
        toast("Успешно сохранено и применено к игре строк: " + appliedCnt);
        document.querySelector("#untranslatedModal").classList.add("hidden");
        if (S.game && samePath(S.game.path, targetPath)) {
          detectGame(targetPath, true);
        }
      } else {
        toast((r && r.error) || "Ошибка сохранения", true);
      }
    } catch (err) {
      if (saveToken !== untranslatedSaveSeq || !viewIsCurrent()) return;
      toast("Ошибка: " + String(err), true);
    } finally {
      untranslatedSaving = false;
      // Only the still-displayed list may release its own busy button.
      if (saveToken === untranslatedSaveSeq && viewIsCurrent()) {
        b.disabled = false;
        b.innerHTML = origTxt;
      } else {
        // The modal was reopened for another view while this write was in
        // flight. Reload the currently visible view from server truth now that
        // the write has settled, instead of showing data read before it.
        const modal = document.querySelector("#untranslatedModal");
        if (modal && !modal.classList.contains("hidden") && currentUntranslatedGame) {
          openUntranslated(currentUntranslatedGame);
        }
      }
    }
  });
}

/* ============================================================
   Меню корректирования имён и пола персонажей
   ============================================================ */

var currentCharactersGame = null;
var currentCharactersData = null;
var charactersLoadSeq = 0;
var charactersSaveSeq = 0;
var charactersSaveButtonHtml = "";
var charactersSaving = false;

const GENDER_PAIRS = [
  // глаголы прошедшего времени: [мужской, женский]
  ["сказал", "сказала"], ["пошёл", "пошла"], ["пошел", "пошла"], ["был", "была"],
  ["сделал", "сделала"], ["увидел", "увидела"], ["понял", "поняла"], ["хотел", "хотела"],
  ["думал", "думала"], ["мог", "могла"], ["решил", "решила"], ["знал", "знала"],
  ["нашёл", "нашла"], ["нашел", "нашла"], ["заметил", "заметила"], ["подумал", "подумала"],
  ["услышал", "услышала"], ["почувствовал", "почувствовала"], ["смотрел", "смотрела"],
  ["взял", "взяла"], ["отдал", "отдала"], ["умер", "умерла"], ["вернулся", "вернулась"],
  ["согласился", "согласилась"], ["остался", "осталась"], ["испугался", "испугалась"],
  ["ошибся", "ошиблась"], ["надеялся", "надеялась"], ["проснулся", "проснулась"],
  ["уверен", "уверена"], ["готов", "готова"], ["должен", "должна"], ["рад", "рада"],
  ["благодарен", "благодарна"], ["один", "одна"], ["сам", "сама"]
];

function convertGenderText(text, toGender) {
  if (!text) return text;
  let res = text;
  const bL = "(?<![А-Яа-яЁёA-Za-z0-9_])";
  const bR = "(?![А-Яа-яЁёA-Za-z0-9_])";
  GENDER_PAIRS.forEach(([m, f]) => {
    if (toGender === "female") {
      const reLower = new RegExp(bL + m + bR, "g");
      const reCap = new RegExp(bL + m.charAt(0).toUpperCase() + m.slice(1) + bR, "g");
      res = res.replace(reLower, f);
      res = res.replace(reCap, f.charAt(0).toUpperCase() + f.slice(1));
    } else if (toGender === "male") {
      const reLower = new RegExp(bL + f + bR, "g");
      const reCap = new RegExp(bL + f.charAt(0).toUpperCase() + f.slice(1) + bR, "g");
      res = res.replace(reLower, m);
      res = res.replace(reCap, m.charAt(0).toUpperCase() + m.slice(1));
    }
  });
  return res;
}

async function openCharacters(gamePath) {
  const token = ++charactersLoadSeq;
  const isCurrent = () => token === charactersLoadSeq;
  currentCharactersGame = gamePath;
  currentCharactersData = null;
  var m = document.querySelector("#charactersModal");
  var namesList = document.querySelector("#charactersNamesList");
  var diagList = document.querySelector("#charactersDialoguesList");
  var searchInput = document.querySelector("#charSearch");
  var saveButton = document.querySelector("#charactersSave");
  if (searchInput) searchInput.value = "";
  if (!m || !namesList || !diagList) return;
  if (saveButton) {
    saveButton.classList.add("hidden");
    if (!charactersSaving) {
      saveButton.disabled = false;
      if (charactersSaveButtonHtml) saveButton.innerHTML = charactersSaveButtonHtml;
    }
  }

  namesList.innerHTML = '<div class="muted small" style="padding: 32px; text-align: center;"><span class="i">' + svg("refresh") + '</span> Загрузка имён и персонажей...</div>';
  diagList.innerHTML = "";
  m.classList.remove("hidden");

  try {
    var r = await api().get_characters_and_glossary(gamePath);
    if (!isCurrent()) return;
    if (!r || !r.ok) {
      currentCharactersGame = null;
      if (saveButton) saveButton.classList.add("hidden");
      namesList.innerHTML = '<div class="msg e" style="margin: 16px;"><span>' + esc((r && r.error) || "Не удалось загрузить данные игры") + '</span></div>';
      return;
    }

    currentCharactersData = r;
    var chars = r.characters || [];
    var terms = r.terms || [];
    var dialogues = r.dialogues || [];

    var charCountEl = document.querySelector("#charCount");
    if (charCountEl) charCountEl.textContent = chars.length + terms.length;
    var charDiagCountEl = document.querySelector("#charDiagCount");
    if (charDiagCountEl) charDiagCountEl.textContent = dialogues.length;

    renderCharactersTab(chars, terms);
    renderDialoguesTab(dialogues);
    if (saveButton && !charactersSaving) saveButton.classList.remove("hidden");
  } catch (err) {
    if (!isCurrent()) return;
    currentCharactersGame = null;
    if (saveButton) saveButton.classList.add("hidden");
    namesList.innerHTML = '<div class="msg e" style="margin: 16px;"><span>Ошибка: ' + esc(String(err)) + '</span></div>';
  }
}

function renderCharactersTab(chars, terms) {
  var list = document.querySelector("#charactersNamesList");
  if (!list) return;

  var html = "";
  if (!chars.length && !terms.length) {
    html = '<div class="msg ok" style="margin: 16px;"><span>Имена персонажей и глоссарий не найдены в этой игре.</span></div>';
    list.innerHTML = html;
    return;
  }

  if (chars.length > 0) {
    html += '<h3 style="margin: 8px 0 12px; font-size: 13px; text-transform: uppercase; letter-spacing: 0.5px; opacity: 0.7;">Имена персонажей (' + chars.length + ')</h3>';
    chars.forEach((c, idx) => {
      const srcName = typeof c === "string" ? c : (c.source || "");
      const trVal = typeof c === "string" ? "" : (c.translation || "");
      const genderVal = typeof c === "string" ? "neutral" : (c.gender || "neutral");
      html += '<div class="untrans-card char-card" data-source="' + esc(srcName) + '">';
      html += '  <div class="untrans-meta">';
      html += '    <div class="row gap-xs" style="align-items: center;">';
      html += '      <span class="chip" style="background: rgba(139, 92, 246, 0.2); border-color: rgba(139, 92, 246, 0.4); color: #c4b5fd; font-weight: 600; padding: 2px 7px; border-radius: 4px; font-size: 11px;">Имя</span>';
      html += '      <b style="font-size: 14.5px; color: #fff; letter-spacing: 0.02em;">' + esc(srcName) + '</b>';
      html += '    </div>';
      html += '    <div class="gender-selector" data-source="' + esc(srcName) + '">';
      html += '      <span style="font-size: 11px; margin-right: 4px; opacity: 0.7;">Пол:</span>';
      html += '      <button type="button" class="gender-pill male ' + (genderVal === "m" ? "active" : "") + '" data-gender="m" title="Мужской род">♂ Мужской</button>';
      html += '      <button type="button" class="gender-pill female ' + (genderVal === "f" ? "active" : "") + '" data-gender="f" title="Женский род">♀ Женский</button>';
      html += '      <button type="button" class="gender-pill neutral ' + (genderVal === "neutral" ? "active" : "") + '" data-gender="neutral" title="Не указан">—</button>';
      html += '    </div>';
      html += '  </div>';
      html += '  <div class="row gap" style="margin-top: 6px;">';
      html += '    <input type="text" class="char-name-input" data-source="' + esc(srcName) + '" value="' + esc(trVal) + '" placeholder="Русское имя персонажа..." style="flex: 1; padding: 8px 12px; border-radius: 8px; background: rgba(0,0,0,0.4); color: #fff; border: 1px solid var(--border); font-size: 13px;">';
      html += '  </div>';
      html += '</div>';
    });
  }

  if (terms.length > 0) {
    html += '<h3 style="margin: 16px 0 12px; font-size: 13px; text-transform: uppercase; letter-spacing: 0.5px; opacity: 0.7;">Термины и глоссарий (' + terms.length + ')</h3>';
    terms.forEach((t) => {
      const sName = typeof t === "string" ? t : (t.source || "");
      const trVal = typeof t === "string" ? "" : (t.translation || t.target || "");
      html += '<div class="untrans-card term-card" data-source="' + esc(sName) + '">';
      html += '  <div class="untrans-meta">';
      html += '    <div class="row gap-xs" style="align-items: center;">';
      html += '      <span class="chip" style="background: rgba(59, 130, 246, 0.2); border-color: rgba(59, 130, 246, 0.4); color: #93c5fd; font-weight: 600; padding: 2px 7px; border-radius: 4px; font-size: 11px;">Термин</span>';
      html += '      <b style="font-size: 14px; color: #fff;">' + esc(sName) + '</b>';
      html += '    </div>';
      html += '  </div>';
      html += '  <input type="text" class="term-input" data-source="' + esc(sName) + '" value="' + esc(trVal) + '" placeholder="Русский перевод термина..." style="width: 100%; box-sizing: border-box; padding: 8px 12px; border-radius: 8px; background: rgba(0,0,0,0.4); color: #fff; border: 1px solid var(--border); font-size: 13px; margin-top: 6px;">';
      html += '</div>';
    });
  }

  list.innerHTML = html;

  // Gender pills click handlers with auto-sync to character dialogues
  list.querySelectorAll(".gender-pill").forEach(p => {
    p.addEventListener("click", () => {
      const parent = p.closest(".gender-selector");
      if (!parent) return;
      parent.querySelectorAll(".gender-pill").forEach(x => x.classList.remove("active"));
      p.classList.add("active");
      const srcName = parent.dataset.source;
      const g = p.dataset.gender;
      if (currentCharactersData && currentCharactersData.characters) {
        const item = currentCharactersData.characters.find(c => (typeof c === "string" ? c : c.source) === srcName);
        if (item && typeof item === "object") item.gender = g;
      }

      // Auto-adapt dialogues of this character to the chosen gender
      if (g === "f" || g === "m") {
        const targetGender = g === "f" ? "female" : "male";
        let diagCount = 0;
        document.querySelectorAll("#charactersDialoguesList .char-diag-card").forEach(card => {
          const chip = card.querySelector(".chip.accent");
          if (chip && chip.textContent.trim() === srcName) {
            const tx = card.querySelector(".char-diag-textarea");
            if (tx && tx.value) {
              const oldV = tx.value;
              const newV = convertGenderText(oldV, targetGender);
              if (newV !== oldV) {
                tx.value = newV;
                diagCount++;
              }
            }
          }
        });
        if (diagCount > 0) {
          toast(`В ${diagCount} репликах персонажа ${srcName} согласован ${g === "f" ? "женский" : "мужской"} род`);
        }
      }
    });
  });
}

function renderDialoguesTab(dialogues) {
  var list = document.querySelector("#charactersDialoguesList");
  if (!list) return;

  var html = "";
  if (!dialogues.length) {
    html = '<div class="msg ok" style="margin: 16px;"><span>Реплик персонажей не найдено.</span></div>';
    list.innerHTML = html;
    return;
  }

  dialogues.forEach((d, idx) => {
    html += '<div class="untrans-card char-diag-card" data-id="' + esc(d.id) + '" data-source="' + esc(d.source) + '">';
    html += '  <div class="untrans-meta">';
    html += '    <span><b>#' + (idx + 1) + '</b> ' + (d.character ? '<span class="chip accent">' + esc(d.character) + '</span>' : '') + '</span>';
    html += '    <div class="row gap">';
    html += '      <button type="button" class="btn ghost sm diag-to-fem" title="Сменить глаголы на женский род (пошла, сказала)">♀ В женский</button>';
    html += '      <button type="button" class="btn ghost sm diag-to-masc" title="Сменить глаголы на мужской род (пошел, сказал)">♂ В мужской</button>';
    html += '      <button type="button" class="btn ghost sm diag-copy" title="Скопировать оригинальный текст реплики"><span class="i">' + svg("copy") + '</span> Копировать</button>';
    html += '    </div>';
    html += '  </div>';
    html += '  <div class="untrans-source" style="margin-bottom: 6px;">' + esc(d.source) + '</div>';
    html += '  <textarea class="char-diag-textarea" data-id="' + esc(d.id) + '" placeholder="Русский перевод реплики..." style="width: 100%; min-height: 52px; resize: vertical; border-radius: 8px; padding: 8px 12px; background: rgba(0,0,0,0.45); color: #fff; border: 1px solid var(--border); font-family: inherit; font-size: 13.5px; box-sizing: border-box;">' + esc(d.translation || "") + '</textarea>';
    html += '</div>';
  });

  list.innerHTML = html;

  // Single line gender conversion
  list.querySelectorAll(".diag-to-fem").forEach(btn => {
    btn.addEventListener("click", () => {
      const card = btn.closest(".char-diag-card");
      if (!card) return;
      const tx = card.querySelector(".char-diag-textarea");
      if (tx) {
        tx.value = convertGenderText(tx.value, "female");
        toast("Применён женский род к реплике");
      }
    });
  });

  list.querySelectorAll(".diag-to-masc").forEach(btn => {
    btn.addEventListener("click", () => {
      const card = btn.closest(".char-diag-card");
      if (!card) return;
      const tx = card.querySelector(".char-diag-textarea");
      if (tx) {
        tx.value = convertGenderText(tx.value, "male");
        toast("Применён мужской род к реплике");
      }
    });
  });

  // Copy button
  list.querySelectorAll(".diag-copy").forEach(btn => {
    btn.addEventListener("click", async () => {
      const card = btn.closest(".char-diag-card");
      if (!card) return;
      const src = card.dataset.source || "";
      await copyText(src);
      const orig = btn.innerHTML;
      btn.innerHTML = '<span class="i">' + svg("check") + '</span> Скопировано!';
      setTimeout(() => { btn.innerHTML = orig; }, 1400);
    });
  });
}

// Tabs switching in characters modal
var tabNamesBtn = document.querySelector("#tabNamesBtn");
var tabDiagBtn = document.querySelector("#tabDiagBtn");
if (tabNamesBtn && tabDiagBtn) {
  tabNamesBtn.addEventListener("click", () => {
    tabNamesBtn.classList.add("active");
    tabDiagBtn.classList.remove("active");
    document.querySelector("#charactersNamesList").classList.remove("hidden");
    document.querySelector("#charactersDialoguesList").classList.add("hidden");
  });
  tabDiagBtn.addEventListener("click", () => {
    tabDiagBtn.classList.add("active");
    tabNamesBtn.classList.remove("active");
    document.querySelector("#charactersDialoguesList").classList.remove("hidden");
    document.querySelector("#charactersNamesList").classList.add("hidden");
  });
}

// Search filter in characters modal
var charSearch = document.querySelector("#charSearch");
if (charSearch) {
  charSearch.addEventListener("input", (ev) => {
    const q = (ev.target.value || "").toLowerCase().trim();
    document.querySelectorAll("#charactersNamesList .untrans-card").forEach(c => {
      const s = (c.dataset.source || "").toLowerCase();
      c.classList.toggle("hidden", !!q && !s.includes(q));
    });
    document.querySelectorAll("#charactersDialoguesList .char-diag-card").forEach(c => {
      const s = (c.dataset.source || "").toLowerCase();
      const tx = c.querySelector(".char-diag-textarea");
      const val = tx ? tx.value.toLowerCase() : "";
      c.classList.toggle("hidden", !!q && !s.includes(q) && !val.includes(q));
    });
  });
}

// Batch gender change across all dialogues
var charAutoGenderFem = document.querySelector("#charAutoGenderFem");
if (charAutoGenderFem) {
  charAutoGenderFem.addEventListener("click", () => {
    let changed = 0;
    document.querySelectorAll("#charactersDialoguesList .char-diag-textarea").forEach(tx => {
      const oldVal = tx.value;
      const newVal = convertGenderText(oldVal, "female");
      if (newVal !== oldVal) {
        tx.value = newVal;
        changed++;
      }
    });
    toast("В репликах согласован женский род (изменено строк: " + changed + ")");
  });
}

var charAutoGenderMasc = document.querySelector("#charAutoGenderMasc");
if (charAutoGenderMasc) {
  charAutoGenderMasc.addEventListener("click", () => {
    let changed = 0;
    document.querySelectorAll("#charactersDialoguesList .char-diag-textarea").forEach(tx => {
      const oldVal = tx.value;
      const newVal = convertGenderText(oldVal, "male");
      if (newVal !== oldVal) {
        tx.value = newVal;
        changed++;
      }
    });
    toast("В репликах согласован мужской род (изменено строк: " + changed + ")");
  });
}

// Save characters and glossary
var charactersSave = document.querySelector("#charactersSave");
if (charactersSave) {
  charactersSaveButtonHtml = charactersSave.innerHTML;
  charactersSave.addEventListener("click", async () => {
    if (!currentCharactersGame || !currentCharactersData) return;
    if (charactersSaving) return;
    // Bind this save to the data and path currently displayed; a late response
    // from a previous game must not close/refresh the newly opened one.
    var targetPath = currentCharactersGame;
    var targetData = currentCharactersData;
    var viewToken = charactersLoadSeq;
    var saveToken = ++charactersSaveSeq;
    var viewIsCurrent = () => viewToken === charactersLoadSeq && samePath(currentCharactersGame || "", targetPath);

    // Collect characters safely without fragile CSS selectors
    const charInputs = {};
    document.querySelectorAll(".char-name-input").forEach(inp => {
      const s = inp.getAttribute("data-source") || inp.dataset.source;
      if (s) charInputs[s] = inp.value.trim();
    });

    const termInputs = {};
    document.querySelectorAll(".term-input").forEach(inp => {
      const s = inp.getAttribute("data-source") || inp.dataset.source;
      if (s) termInputs[s] = inp.value.trim();
    });

    var chars = (targetData.characters || []).map(c => {
      const srcName = typeof c === "string" ? c : (c.source || "");
      const tr = charInputs[srcName] !== undefined ? charInputs[srcName] : (typeof c === "string" ? "" : (c.translation || ""));
      const gender = typeof c === "string" ? "neutral" : (c.gender || "neutral");
      return {
        source: srcName,
        translation: tr,
        gender: gender,
        ids: c.ids || []
      };
    });

    var terms = (targetData.terms || []).map(t => {
      const srcName = typeof t === "string" ? t : (t.source || "");
      const tr = termInputs[srcName] !== undefined ? termInputs[srcName] : (typeof t === "string" ? "" : (t.translation || t.target || ""));
      return {
        source: srcName,
        translation: tr
      };
    });

    // Collect dialogues
    var diags = [];
    document.querySelectorAll("#charactersDialoguesList .char-diag-textarea").forEach(tx => {
      diags.push({
        id: tx.dataset.id,
        translation: tx.value.trim()
      });
    });

    var b = charactersSave;
    var origTxt = charactersSaveButtonHtml || b.innerHTML;
    charactersSaving = true;
    b.disabled = true;
    b.innerHTML = '<span class="i">' + svg("refresh") + '</span> Сохраняю и применяю к игре...';

    try {
      var r = await api().save_characters_and_glossary(targetPath, chars, terms, diags);
      if (saveToken !== charactersSaveSeq || !viewIsCurrent()) return;
      if (r && r.ok) {
        toast("Имена, пол и реплики сохранены и встроены в игру!");
        document.querySelector("#charactersModal").classList.add("hidden");
        if (S.game && samePath(S.game.path, targetPath)) {
          detectGame(targetPath, true);
        }
      } else {
        toast((r && r.error) || "Ошибка сохранения", true);
      }
    } catch (err) {
      if (saveToken !== charactersSaveSeq || !viewIsCurrent()) return;
      toast("Ошибка: " + String(err), true);
    } finally {
      charactersSaving = false;
      if (saveToken === charactersSaveSeq && viewIsCurrent()) {
        b.disabled = false;
        b.innerHTML = origTxt;
      } else {
        // A different view is on screen now: refresh it after the older write
        // settles so it does not keep pre-save data.
        const modal = document.querySelector("#charactersModal");
        if (modal && !modal.classList.contains("hidden") && currentCharactersGame) {
          openCharacters(currentCharactersGame);
        }
      }
    }
  });
}

/* ==========================================================
   v4.0 Ultimate Edition UI Handlers (Queue, Glossary, Fonts)
   ========================================================== */

// --- QUEUE MANAGER ---
let currentQueueData = { items: [], shutdown_on_finish: false };

async function updateQueueBadge() {
  try {
    const r = await api().queue_get();
    if (r && r.ok) {
      currentQueueData = r.queue;
      const count = (r.queue.items || []).filter(x => x.status === "pending").length;
      const dot = $("#navQueueDot");
      if (dot) dot.classList.toggle("hidden", count === 0);
    }
  } catch (e) {}
}

async function loadQueue() {
  try {
    const r = await api().queue_get();
    if (!r || !r.ok) return;
    currentQueueData = r.queue;
    const wasInQueue = !!S.inQueue;
    S.inQueue = !!r.running;
    if (S.inQueue) { S.busy = true; S.running = true; }
    else if (wasInQueue) { S.busy = false; S.running = false; }
    const items = r.queue.items || [];
    const emptyEl = $("#queueEmpty");
    const listEl = $("#queueList");
    const shutBox = $("#queueShutdown");
    const runBtn = $("#queueRunBtn");
    const stopBtn = $("#queueStopBtn");
    const clearBtn = $("#queueClearBtn");
    const hasPending = items.some((it) => it.status === "pending");

    if (shutBox) shutBox.checked = !!r.queue.shutdown_on_finish;
    if (runBtn) {
      runBtn.disabled = !!S.inQueue || !hasPending;
      runBtn.title = hasPending
        ? "Запустить перевод ожидающих игр"
        : "Сначала добавьте игры в очередь из «Моих игр»";
    }
    if (stopBtn) {
      stopBtn.classList.toggle("hidden", !S.inQueue);
      stopBtn.disabled = !S.inQueue;
    }
    if (clearBtn) {
      clearBtn.disabled = items.length === 0 || !!S.inQueue;
      clearBtn.title = S.inQueue
        ? "Очередь выполняется — дождитесь завершения"
        : items.length === 0 ? "Очередь пуста" : "Удалить все задачи из очереди";
    }

    if (items.length === 0) {
      if (emptyEl) emptyEl.classList.remove("hidden");
      if (listEl) listEl.innerHTML = "";
      return;
    }

    if (emptyEl) emptyEl.classList.add("hidden");
    if (!listEl) return;

    listEl.innerHTML = items.map((it, idx) => {
      const statusMap = {
        pending: '<span class="queue-status-pill queue-status-pending">Ожидает</span>',
        running: '<span class="queue-status-pill queue-status-running">Переводится…</span>',
        done: '<span class="queue-status-pill queue-status-done">Готово</span>',
        error: '<span class="queue-status-pill queue-status-error">Ошибка</span>'
      };
      const stPill = statusMap[it.status] || statusMap.pending;
      const engName = it.engine ? (it.engine.toUpperCase()) : "ИГРА";
      return `<div class="queue-item" data-path="${esc(it.path)}">
        <div style="font-size: 24px; opacity: 0.8;">🎮</div>
        <div class="grow">
          <div style="font-weight: 600; font-size: 15px;">${esc(it.title)}</div>
          <div class="mono small muted">${esc(it.path)}</div>
        </div>
        <div><span class="chip accent">${esc(engName)}</span></div>
        <div>${stPill}</div>
        <button class="icon-btn queue-del" data-path="${esc(it.path)}" title="Удалить из очереди" style="color: var(--danger);"><span class="i" data-icon="x"></span></button>
      </div>`;
    }).join("");

    listEl.querySelectorAll(".queue-del").forEach(b => {
      b.addEventListener("click", async () => {
        if (S.inQueue) return toast("Очередь выполняется — дождитесь завершения", true);
        const p = b.dataset.path;
        await api().queue_remove(p);
        toast("Удалено из очереди");
        loadQueue();
        updateQueueBadge();
      });
    });
  } catch (e) {
    log("loadQueue error: " + e);
  }
}

async function runQueue() {
  if (S.inQueue || S.busy) return toast("Дождитесь завершения текущей задачи", true);
  const items = (currentQueueData.items || []).filter(x => x.status === "pending");
  if (items.length === 0) {
    return toast("В очереди нет ожидающих игр!");
  }
  try {
    // The Rust worker owns the queue and its RunGuard. It survives WebView
    // reloads and reports progress through queue_changed / queue_finished.
    const res = await api().queue_run();
    if (!res || !res.ok) {
      return toast((res && res.error) || "Не удалось запустить очередь", true);
    }
    S.inQueue = true;
    S.busy = true;
    S.running = true;
    updateRunState();
    await loadQueue();
    updateQueueBadge();
  } catch (err) {
    toast("Не удалось запустить очередь: " + err, true);
    await loadQueue();
  }
}

// --- GLOSSARY MANAGER ---
let allGlossaryTerms = [];
let glossaryScope = "global";

function currentGlossaryGame() {
  return S.game || S.lib.current || null;
}

async function loadGlossary() {
  try {
    const glossaryDescription = $("#glossaryDescription");
    if (glossaryDescription) {
      glossaryDescription.textContent = glossaryScope === "project"
        ? "Термины этой игры: они применяются только к выбранной игре и не меняют общий словарь."
        : "Общий словарь ключевых слов, имён и терминов — действует для всех игр. Модель соблюдает его при машинном и нейросетевом переводе.";
    }
    let terms = [];
    if (glossaryScope === "project") {
      const g = currentGlossaryGame();
      if (!g) {
        allGlossaryTerms = [];
        renderGlossaryRows([]);
        if ($("#glCount")) $("#glCount").textContent = "Игра не выбрана";
        if ($("#glossaryScopeHint")) $("#glossaryScopeHint").textContent = "Выберите игру в «Моих играх»";
        return;
      }
      const r = await api().project_glossary_list(g.path);
      if (!r || !r.ok) {
        allGlossaryTerms = [];
        renderGlossaryRows([]);
        if ($("#glCount")) $("#glCount").textContent = "Для этой игры: 0";
        return;
      }
      terms = r.terms || [];
    } else {
      const r = await api().glossary_list();
      if (!r || !r.ok) return;
      terms = r.terms || [];
    }
    allGlossaryTerms = terms;
    renderGlossaryRows(allGlossaryTerms);
    const cnt = $("#glCount");
    if (cnt) cnt.textContent = (glossaryScope === "project" ? "Для этой игры: " : "Всего терминов: ") + allGlossaryTerms.length;
    const hint = $("#glossaryScopeHint");
    if (hint) {
      if (glossaryScope === "project") {
        const g = currentGlossaryGame();
        hint.textContent = g ? `Только для «${g.title || g.name}»` : "Выберите игру в «Моих играх»";
      } else {
        hint.textContent = "Общий словарь · применяется ко всем играм";
      }
    }
    $$("#glossaryImportBtn, #glossaryExportBtn").forEach((b) => b.classList.toggle("hidden", glossaryScope === "project"));
  } catch (e) {
    log("loadGlossary error: " + e);
  }
}

let glEditingId = null;

function renderGlossaryRows(terms) {
  const list = $("#glossaryList");
  if (!list) return;

  if (terms.length === 0) {
    list.innerHTML = '<div style="padding: 24px; text-align: center;" class="muted">Терминов пока нет. Добавьте первый термин выше!</div>';
    return;
  }

  list.innerHTML = terms.map(t => {
    const isEditing = String(t.id) === String(glEditingId);
    if (isEditing) {
      return `<div class="gl-row editing" data-id="${t.id}" style="background: rgba(142, 107, 247, 0.08);">
        <div style="flex: 2;"><input type="text" class="gl-edit-input" id="glEditSrc_${t.id}" value="${esc(t.source)}" placeholder="Оригинал"></div>
        <div style="flex: 2;"><input type="text" class="gl-edit-input" id="glEditTgt_${t.id}" value="${esc(t.target)}" placeholder="Русский перевод"></div>
        <div style="flex: 1.2;"><input type="text" class="gl-edit-input" id="glEditCat_${t.id}" value="${esc(t.category || "")}" placeholder="Категория"></div>
        <div style="width: 85px; text-align: right; display: flex; gap: 4px; justify-content: flex-end;">
          <button class="gl-save-btn btn primary sm" data-id="${t.id}" title="Сохранить (Enter)" style="padding: 4px 8px; height: 28px;">${icon("check")}</button>
          <button class="gl-cancel-btn btn ghost sm" data-id="${t.id}" title="Отмена (Esc)" style="padding: 4px 8px; height: 28px;">${icon("x")}</button>
        </div>
      </div>`;
    }
    return `<div class="gl-row" data-id="${t.id}" title="Двойной клик для редактирования">
      <div style="flex: 2; font-weight: 500;">${esc(t.source)}</div>
      <div style="flex: 2; color: var(--ok);">${esc(t.target)}</div>
      <div style="flex: 1.2;" class="muted small">${esc(t.category || "—")}</div>
      <div style="width: 85px; text-align: right; display: flex; gap: 4px; justify-content: flex-end;">
        <button class="gl-edit-btn" data-id="${t.id}" title="Редактировать термин">${icon("pen")}</button>
        <button class="gl-del-btn" data-id="${t.id}" title="Удалить термин">${icon("trash")}</button>
      </div>
    </div>`;
  }).join("");

  // Edit button
  list.querySelectorAll(".gl-edit-btn").forEach(btn => {
    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      glEditingId = btn.dataset.id;
      renderGlossaryRows(terms);
      const input = $(`#glEditSrc_${glEditingId}`);
      if (input) input.focus();
    });
  });

  // Double click on row to edit
  list.querySelectorAll(".gl-row:not(.editing)").forEach(row => {
    row.addEventListener("dblclick", () => {
      glEditingId = row.dataset.id;
      renderGlossaryRows(terms);
      const input = $(`#glEditSrc_${glEditingId}`);
      if (input) input.focus();
    });
  });

  // Save button
  list.querySelectorAll(".gl-save-btn").forEach(btn => {
    const tid = btn.dataset.id;
    const saveHandler = async () => {
      const srcEl = $(`#glEditSrc_${tid}`);
      const tgtEl = $(`#glEditTgt_${tid}`);
      const catEl = $(`#glEditCat_${tid}`);
      if (!srcEl || !tgtEl) return;
      const s = srcEl.value.trim();
      const tr = tgtEl.value.trim();
      const c = catEl ? catEl.value.trim() : "";
      if (!s || !tr) {
        toast("Заполните оригинал и перевод!", true);
        return;
      }
      let r;
      if (glossaryScope === "project") {
        const g = currentGlossaryGame();
        if (!g) return toast("Сначала выберите игру в «Моих играх»!", true);
        const term = allGlossaryTerms.find((x) => String(x.id) === String(tid));
        r = await api().project_glossary_replace(g.path, term ? term.source : s, s, tr);
      } else {
        r = await api().glossary_edit(Number(tid), s, tr, c);
      }
      if (r && r.ok) {
        toast(r.message || "Термин обновлён!");
        glEditingId = null;
        loadGlossary();
      } else {
        toast((r && r.error) || "Ошибка сохранения термина", true);
      }
    };

    btn.addEventListener("click", saveHandler);

    // Enter / Escape in inputs
    [`#glEditSrc_${tid}`, `#glEditTgt_${tid}`, `#glEditCat_${tid}`].forEach(sel => {
      const input = $(sel);
      if (input) {
        input.addEventListener("keydown", (e) => {
          if (e.key === "Enter") saveHandler();
          if (e.key === "Escape") { glEditingId = null; renderGlossaryRows(terms); }
        });
      }
    });
  });

  // Cancel button
  list.querySelectorAll(".gl-cancel-btn").forEach(btn => {
    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      glEditingId = null;
      renderGlossaryRows(terms);
    });
  });

  // Delete button
  list.querySelectorAll(".gl-del-btn").forEach(btn => {
    btn.addEventListener("click", async (e) => {
      e.stopPropagation();
      const tid = btn.dataset.id;
      let r;
      if (glossaryScope === "project") {
        const g = currentGlossaryGame();
        if (!g) return toast("Сначала выберите игру в «Моих играх»!", true);
        const term = allGlossaryTerms.find((x) => String(x.id) === String(tid));
        r = await api().project_glossary_delete(g.path, term ? term.source : "");
      } else {
        r = await api().glossary_delete(Number(tid));
      }
      if (r && r.ok) {
        toast(r.message || "Термин удалён");
        loadGlossary();
      } else {
        toast((r && r.error) || "Ошибка удаления термина", true);
      }
    });
  });
}

// --- FONTS MANAGER ---
function loadFonts() {
  const titleEl = $("#fontGameTitle");
  const g = S.game || S.lib.current;
  if (titleEl) {
    if (g) {
      const gTitle = g.title || g.name || "Игра";
      titleEl.textContent = gTitle + " (" + (g.engine_title || g.engine || "Игра") + ") — " + g.path;
    } else {
      titleEl.textContent = "Игра не выбрана — перейдите во вкладку «Мои игры» или главную";
    }
  }
  loadFontStatus();
}

async function loadFontStatus() {
  const badge = $("#fontInstallBadge");
  const msg = $("#fontStatusMsg");
  const restore = $("#fontRestoreBtn");
  const g = S.game || S.lib.current;
  if (!g || !g.path) {
    if (badge) { badge.textContent = "Игра не выбрана"; badge.className = "font-install-badge"; }
    if (msg) msg.textContent = "Выберите игру, чтобы проверить статус шрифта.";
    if (restore) restore.disabled = true;
    return;
  }
  const path = g.path;
  if (badge) { badge.textContent = "Проверка…"; badge.className = "font-install-badge info"; }
  try {
    const r = await api().font_status(path);
    if ((S.game || S.lib.current || {}).path !== path) return;
    if (r && r.ok && r.installed) {
      const parts = Array.isArray(r.applied) ? r.applied : [];
      if (badge) { badge.textContent = "✓ Внедрён"; badge.className = "font-install-badge ok"; }
      if (msg) msg.textContent = "PT Sans внедрён: " + parts.join(" · ");
      if (restore) restore.disabled = false;
    } else if (r && r.ok) {
      if (badge) { badge.textContent = "Не внедрён"; badge.className = "font-install-badge warn"; }
      if (msg) msg.textContent = "Готов к установке PT Sans в файлы игры.";
      if (restore) restore.disabled = true;
    } else {
      if (badge) { badge.textContent = "Не удалось проверить"; badge.className = "font-install-badge warn"; }
      if (msg) msg.textContent = (r && r.error) || "Не удалось проверить статус шрифта.";
      if (restore) restore.disabled = true;
    }
  } catch (err) {
    if (badge) { badge.textContent = "Не удалось проверить"; badge.className = "font-install-badge warn"; }
    if (msg) msg.textContent = "Не удалось проверить статус шрифта.";
    if (restore) restore.disabled = true;
    log("loadFontStatus error: " + err);
  }
}


// ==========================================
// KOTODAMA STRING STUDIO (Editor & Corrector)
// ==========================================
S.editor = {
  strings: [],
  filtered: [],
  activeIndex: -1,
  filter: "all",
  search: "",
  speaker: "all",
  page: 0,
  pageSize: 150,
  gameDir: null,
  pendingSelectIdx: null,
  saving: false
};
let editorLoadSeq = 0;

// Ask what to do with the edited row before switching rows, reloading or
// switching games. "alt" = discard, "main" = save, null = cancel such a move.
async function resolveEditorUnsavedChanges() {
  if (!S.editor.dirty) return true;
  const choice = await choiceBox(
    "Несохранённые изменения",
    "В текущей строке есть несохранённые изменения. Сохранить их перед загрузкой другой игры или обновлением списка?",
    "Не сохранять",
    "Сохранить"
  );
  if (choice === null) return false;
  if (choice === "main") {
    const saved = await saveActiveEditorString(false);
    // Save may have succeeded for the old value while the user kept typing.
    // Then the current row is still dirty and must not be replaced/left.
    if (saved && S.editor.dirty) {
      toast("Текст изменился во время сохранения — строка оставлена открытой. Сохраните её ещё раз.", true);
    }
    return saved && !S.editor.dirty;
  }
  // Discard: the caller will replace the editor data next.
  S.editor.dirty = false;
  updateEditorDirtyUi();
  return true;
}

function syncEditorGameSelectToEditor() {
  const gameSelect = $("#editorGameSelect");
  if (!gameSelect || !S.editor.gameDir) return;
  if (samePath(gameSelect.value, S.editor.gameDir)) return;
  const current = Array.from(gameSelect.options).find((o) => samePath(o.value, S.editor.gameDir));
  if (current) gameSelect.value = current.value;
}

function updateEditorCounts() {
  const list = Array.isArray(S.editor.strings) ? S.editor.strings : [];
  let empty = 0, ai = 0, manual = 0, error = 0;
  for (const item of list) {
    if (item.status === "empty") empty++;
    else if (item.status === "ai") ai++;
    else if (item.status === "manual") manual++;
    else if (item.status === "error") error++;
  }
  if ($("#edCntAll")) $("#edCntAll").textContent = list.length;
  if ($("#edCntEmpty")) $("#edCntEmpty").textContent = empty;
  if ($("#edCntAi")) $("#edCntAi").textContent = ai;
  if ($("#edCntManual")) $("#edCntManual").textContent = manual;
  if ($("#edCntError")) $("#edCntError").textContent = error;

  const filtered = Array.isArray(S.editor.filtered) ? S.editor.filtered : [];
  const retranslateCount = filtered.filter(x => x.status === "empty" || x.status === "error").length;
  if ($("#edRetranslateCount")) $("#edRetranslateCount").textContent = retranslateCount.toLocaleString("ru-RU");
  if ($("#editorRetranslateBtn")) $("#editorRetranslateBtn").disabled = retranslateCount === 0 || S.busy;
}

function clearEditorInspector() {
  S.editor.activeIndex = -1;
  if ($("#edMetaStringId")) $("#edMetaStringId").textContent = "—";
  if ($("#edOrigBox")) $("#edOrigBox").innerHTML = `<span class="muted">—</span>`;
  if ($("#edTextarea")) $("#edTextarea").value = "";
  if ($("#edContextList")) $("#edContextList").innerHTML = "";
  const bar = $("#edOrigTagsBar");
  if (bar) { bar.classList.add("hidden"); bar.innerHTML = ""; }
  const fixBtn = $("#edFixTagsBtn");
  if (fixBtn) fixBtn.classList.add("hidden");
  if ($("#edTagStatusBadge")) { $("#edTagStatusBadge").className = "editor-tag-badge"; $("#edTagStatusBadge").textContent = "—"; }
  if ($("#edLenBadge")) { $("#edLenBadge").className = "editor-tag-badge"; $("#edLenBadge").textContent = "0 / 0"; }
}

async function loadStringEditor(targetGamePath = null) {
  const loadToken = ++editorLoadSeq;
  const titleEl = $("#editorGameTitle");
  const engineEl = $("#editorEngineBadge");
  const statsEl = $("#editorStatsBadge");
  const tableBody = $("#editorTableBody");
  const gameSelect = $("#editorGameSelect");

  // Determine path from explicit argument, previous editor game, main page or settings
  let path = targetGamePath || (S.game && S.game.path) || S.editor.gameDir || (S.lib && S.lib.current && S.lib.current.path);
  if (!path) {
    const pEl = $("#gamePath");
    if (pEl && pEl.textContent.trim()) path = pEl.textContent.trim();
  }
  if (!path && S.init && S.init.settings && S.init.settings.game_dir) {
    path = S.init.settings.game_dir;
  }

  // A reload/switch must never silently replace an edited row. Resolve the
  // prompt before touching editor state; Cancel returns here with everything intact.
  if (S.editor.dirty) {
    const canLeave = await resolveEditorUnsavedChanges();
    if (loadToken !== editorLoadSeq) return;
    if (!canLeave) {
      // Cancel: the dropdown must still show the game the editor is showing.
      syncEditorGameSelectToEditor();
      return;
    }
    if (S.editor.dirty) {
      // Belt-and-braces: a save that raced with newer typing is not a safe exit.
      syncEditorGameSelectToEditor();
      toast("Загрузка отменена: в редакторе есть несохранённые изменения.", true);
      return;
    }
  }
  const prevTitle = titleEl ? titleEl.textContent : "";
  const prevStats = statsEl ? statsEl.textContent : "";
  if (statsEl) statsEl.textContent = "Загрузка строк...";
  if (titleEl) titleEl.textContent = "Поиск проекта...";

  try {
    const res = await api().get_project_strings(path || "");
    if (loadToken !== editorLoadSeq) return;
    if (S.editor.dirty) {
      // The user started editing while the request was in flight — keep their work.
      if (titleEl) titleEl.textContent = prevTitle;
      if (statsEl) statsEl.textContent = prevStats;
      syncEditorGameSelectToEditor();
      toast("Загрузка отменена: в редакторе есть несохранённые изменения.", true);
      return;
    }
    if (!res || !res.ok) {
      S.editor.gameDir = null;
      S.editor.strings = [];
      S.editor.filtered = [];
      S.editor.pendingSelectIdx = null;
      if (titleEl) {
        titleEl.textContent = "Игра не выбрана";
        titleEl.style.display = "inline-block";
      }
      if (gameSelect) gameSelect.style.display = "none";
      if (engineEl) engineEl.textContent = "—";
      if (statsEl) statsEl.textContent = "0 строк";
      if ($("#editorPager")) $("#editorPager").classList.add("hidden");
      if ($("#editorSpeakerSelect")) {
        $("#editorSpeakerSelect").innerHTML = `<option value="all" style="background-color:#0b0f19; color:#f1f5f9;">Все персонажи (0)</option>`;
      }
      updateEditorCounts();
      clearEditorInspector();
      const errText = (res && res.error) || "Запустите русификацию или пробный перевод хотя бы один раз, чтобы создать проект перевода.";
      if (tableBody) {
        let emptyEl = $("#editorEmptyState");
        if (!emptyEl) {
          emptyEl = document.createElement("div");
          emptyEl.id = "editorEmptyState";
          emptyEl.className = "editor-empty-state";
          emptyEl.innerHTML = `<span class="i big">${svg("database")}</span><h3 id="editorEmptyTitle">Проект ещё не создан</h3><p class="muted" id="editorEmptyText"></p>`;
        }
        emptyEl.classList.remove("hidden");
        tableBody.innerHTML = "";
        tableBody.appendChild(emptyEl);
        if ($("#editorEmptyTitle")) $("#editorEmptyTitle").textContent = "Проект ещё не создан";
        if ($("#editorEmptyText")) $("#editorEmptyText").textContent = errText;
      }
      return;
    }

    const nextDir = res.game_dir || path || "";
    const switchedGame = !S.editor.gameDir || !nextDir || !samePath(S.editor.gameDir, nextDir);
    if (switchedGame) {
      S.editor.filter = "all";
      S.editor.speaker = "all";
      S.editor.search = "";
      S.editor.page = 0;
      S.editor.activeIndex = -1;
      $$(".editor-tab").forEach(t => t.classList.toggle("active", (t.dataset.filter || "all") === "all"));
      if ($("#editorSearchInput")) $("#editorSearchInput").value = "";
      if ($("#editorClearSearch")) $("#editorClearSearch").classList.add("hidden");
    }
    S.editor.gameDir = nextDir;

    const gameName = res.game_name || (res.game_dir ? res.game_dir.split(/[\\/]/).filter(Boolean).pop() : "Игра");
    if (titleEl) titleEl.textContent = gameName;
    if (engineEl) engineEl.textContent = res.engine || (S.game && S.game.engine) || "Game";

    // Update S.game if not set
    if (!S.game && res.game_dir) {
      S.game = { path: res.game_dir, name: gameName, title: gameName, engine: res.engine };
    }

    // Populate game switch dropdown if available projects returned
    if (gameSelect && res.available_projects && res.available_projects.length > 0) {
      gameSelect.style.display = "inline-block";
      gameSelect.innerHTML = "";
      res.available_projects.forEach(p => {
        const opt = document.createElement("option");
        const pVal = p.path || p.game_dir || p.folder;
        opt.value = pVal;
        opt.textContent = `${p.name} (${p.count} строк) • ${p.engine}`;
        opt.style.backgroundColor = "#0b0f19";
        opt.style.color = "#f1f5f9";
        if ((res.active_folder && p.folder === res.active_folder) || (res.game_dir && pVal && samePath(pVal, res.game_dir))) {
          opt.selected = true;
        }
        gameSelect.appendChild(opt);
      });
      gameSelect.onchange = (e) => {
        loadStringEditor(e.target.value);
      };
      if (titleEl) titleEl.style.display = "none";
    }

    S.editor.strings = res.entries || [];
    if (statsEl) statsEl.textContent = `${S.editor.strings.length} строк`;

    // Update counts
    const cnt = res.counts || {};
    if ($("#edCntAll")) $("#edCntAll").textContent = cnt.all ?? S.editor.strings.length;
    if ($("#edCntEmpty")) $("#edCntEmpty").textContent = cnt.empty || 0;
    if ($("#edCntAi")) $("#edCntAi").textContent = cnt.ai || 0;
    if ($("#edCntManual")) $("#edCntManual").textContent = cnt.manual || 0;
    if ($("#edCntError")) $("#edCntError").textContent = cnt.error || 0;
    const mCnt = res.missed_count || 0;
    const mBadge = $("#edMissedBadge");
    const mBtn = $("#editorImportMissedBtn");
    if (mBadge) {
      mBadge.textContent = mCnt;
      mBadge.classList.toggle("hidden", mCnt <= 0);
    }
    if (mBtn) mBtn.classList.toggle("accent", mCnt > 0);

    // Populate speakers dropdown
    const spkSelect = $("#editorSpeakerSelect");
    if (spkSelect) {
      spkSelect.innerHTML = `<option value="all" style="background-color:#0b0f19; color:#f1f5f9;">Все персонажи (${(res.speakers || []).length})</option>`;
      (res.speakers || []).forEach(spk => {
        const opt = document.createElement("option");
        opt.value = spk;
        opt.textContent = spk;
        opt.style.backgroundColor = "#0b0f19";
        opt.style.color = "#f1f5f9";
        spkSelect.appendChild(opt);
      });
      spkSelect.value = S.editor.speaker || "all";
    }

    renderEditorTable(switchedGame);

    const pending = S.editor.pendingSelectIdx;
    S.editor.pendingSelectIdx = null;
    if (S.editor.strings.length === 0) {
      clearEditorInspector();
    } else if (pending != null && pending >= 0 && pending < S.editor.strings.length) {
      selectEditorRow(pending);
    } else {
      let initialIdx = (!switchedGame && S.editor.activeIndex >= 0 && S.editor.activeIndex < S.editor.strings.length)
        ? S.editor.activeIndex
        : 0;
      if (switchedGame) {
        const firstEmpty = S.editor.strings.findIndex(e => e.status === "empty" || !e.translation);
        if (firstEmpty !== -1) initialIdx = firstEmpty;
      }
      selectEditorRow(initialIdx);
    }

  } catch (err) {
    if (loadToken !== editorLoadSeq) return;
    if (titleEl) titleEl.textContent = prevTitle;
    if (statsEl) statsEl.textContent = prevStats;
    toast("Ошибка загрузки строк: " + err, true);
  }
}
window.loadStringEditor = loadStringEditor;

function renderEditorTable(resetPage = true) {
  const tb = $("#editorTableBody");
  const pager = $("#editorPager");
  if (!tb) return;

  const f = S.editor.filter;
  const q = (S.editor.search || "").toLowerCase().trim();
  const spk = S.editor.speaker;

  S.editor.filtered = S.editor.strings.filter(item => {
    if (f !== "all" && item.status !== f) return false;
    if (spk !== "all" && item.speaker !== spk) return false;
    if (q) {
      const inSrc = (item.source || "").toLowerCase().includes(q);
      const inTgt = (item.translation || "").toLowerCase().includes(q);
      const inSpk = (item.speaker || "").toLowerCase().includes(q);
      const inId = (item.id || "").toLowerCase().includes(q);
      if (!inSrc && !inTgt && !inSpk && !inId) return false;
    }
    return true;
  });

  if (resetPage) S.editor.page = 0;

  const retranslateCount = S.editor.filtered.filter(x => x.status === "empty" || x.status === "error").length;
  const retCountEl = $("#edRetranslateCount");
  if (retCountEl) retCountEl.textContent = retranslateCount.toLocaleString("ru-RU");
  const retBtn = $("#editorRetranslateBtn");
  if (retBtn) retBtn.disabled = retranslateCount === 0 || S.busy;

  tb.innerHTML = "";

  if (S.editor.filtered.length === 0) {
    if (pager) pager.classList.add("hidden");
    tb.innerHTML = `
      <div class="editor-empty-state">
        <span class="i big">${svg("search")}</span>
        <h3>Строки не найдены</h3>
        <p class="muted">По выбранным фильтрам и поисковому запросу ничего не найдено.</p>
      </div>
    `;
    return;
  }

  const pageSize = S.editor.pageSize || 150;
  const totalFiltered = S.editor.filtered.length;
  const totalPages = Math.max(1, Math.ceil(totalFiltered / pageSize));
  if (S.editor.page >= totalPages) S.editor.page = totalPages - 1;
  if (S.editor.page < 0) S.editor.page = 0;

  const start = S.editor.page * pageSize;
  const end = Math.min(totalFiltered, start + pageSize);
  const pageSlice = S.editor.filtered.slice(start, end);

  if (pager) {
    pager.classList.toggle("hidden", totalPages <= 1);
    const info = $("#edPageInfo");
    if (info) info.textContent = `Стр. ${S.editor.page + 1} из ${totalPages} • ${start + 1}–${end} из ${totalFiltered.toLocaleString("ru-RU")}`;
    if ($("#edPrevPageBtn")) $("#edPrevPageBtn").disabled = S.editor.page <= 0;
    if ($("#edNextPageBtn")) $("#edNextPageBtn").disabled = S.editor.page >= totalPages - 1;
  }

  // Render rows for current page only (instant rendering even on 30k+ strings)
  const frag = document.createDocumentFragment();
  pageSlice.forEach((item) => {
    const row = document.createElement("div");
    const isAct = item.idx === S.editor.activeIndex;
    row.className = "editor-string-row" + (isAct ? " active" : "");
    row.dataset.idx = item.idx;
    row.tabIndex = 0;
    row.setAttribute("role", "button");
    row.setAttribute("aria-label", `Строка ${item.id}: ${item.status_label}`);
    if (isAct) row.setAttribute("aria-current", "true");
    row.addEventListener("click", () => selectEditorRow(item.idx));
    row.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        selectEditorRow(item.idx);
      }
    });

    const spkClass = item.speaker === "Интерфейс" ? "system" : (item.speaker === "Выбор" ? "choice" : "");
    const tgtText = item.translation ? esc(item.translation) : `<span class="ed-col-tgt empty">— Не переведено —</span>`;
    const qaTip = Array.isArray(item.qa_issues) && item.qa_issues.length ? item.qa_issues.join("; ") : item.status_label;

    row.innerHTML = `
      <div class="ed-col-id" title="${esc(item.id)}">${esc(item.id)}</div>
      <div class="ed-col-speaker ${spkClass}" title="${esc(item.speaker)}">${esc(item.speaker)}</div>
      <div class="ed-col-src" title="${esc(item.source)}">${esc(item.source)}</div>
      <div class="ed-col-tgt" title="${esc(item.translation || "")}">${tgtText}</div>
      <div><span class="ed-status-badge ${esc(item.status)}" title="${esc(qaTip)}">${esc(item.status_label)}</span></div>
    `;
    frag.appendChild(row);
  });
  tb.appendChild(frag);
  tb.scrollTop = 0;
}

function syncEditorSelectionToVisiblePage() {
  if (S.editor.dirty) return;
  const filtered = Array.isArray(S.editor.filtered) ? S.editor.filtered : [];
  const pageSize = S.editor.pageSize || 150;
  const start = S.editor.page * pageSize;
  const visible = filtered.slice(start, start + pageSize);
  if (!visible.length) {
    clearEditorInspector();
    return;
  }
  if (!visible.some(x => x.idx === S.editor.activeIndex)) {
    selectEditorRow(visible[0].idx);
  }
}

async function selectEditorRow(origIdx) {
  if (origIdx < 0 || origIdx >= S.editor.strings.length) return;
  // Re-clicking the active row must not reset the textarea to the saved value.
  if (origIdx === S.editor.activeIndex && S.editor.dirty) return;
  if (S.editor.dirty && origIdx !== S.editor.activeIndex) {
    const fromIdx = S.editor.activeIndex;
    const fromItem = S.editor.strings[fromIdx];
    const fromDir = S.editor.gameDir;
    const fromLoadToken = editorLoadSeq;
    const canLeave = await resolveEditorUnsavedChanges();
    if (!canLeave) return;
    // The prompt/save may have outlived the editor state that produced it:
    // a reload may have replaced the list, another row may have been selected,
    // or the user may have typed a newer revision after the modal closed.
    if (fromLoadToken !== editorLoadSeq || S.editor.gameDir !== fromDir
      || S.editor.activeIndex !== fromIdx || S.editor.strings[fromIdx] !== fromItem) return;
    if (origIdx < 0 || origIdx >= S.editor.strings.length) return;
    if (S.editor.dirty) {
      toast("Текст изменился во время сохранения — строка остаётся открытой. Сохраните её ещё раз.", true);
      return;
    }
  }
  const hadRowFocus = !!(document.activeElement
    && document.activeElement.classList
    && document.activeElement.classList.contains("editor-string-row"));
  S.editor.activeIndex = origIdx;
  S.editor.dirty = false;
  updateEditorDirtyUi();

  // Jump table page if row belongs to current filtered set on another page
  if (Array.isArray(S.editor.filtered) && S.editor.filtered.length) {
    const fIdx = S.editor.filtered.findIndex(x => x.idx === origIdx);
    if (fIdx !== -1) {
      const pageSize = S.editor.pageSize || 150;
      const targetPage = Math.floor(fIdx / pageSize);
      if (targetPage !== S.editor.page) {
        S.editor.page = targetPage;
        renderEditorTable(false);
      }
    }
  }

  // Highlight active row in table
  $$(".editor-string-row").forEach(r => {
    const isActive = parseInt(r.dataset.idx, 10) === origIdx;
    r.classList.toggle("active", isActive);
    r.setAttribute("aria-current", isActive ? "true" : "false");
  });
  if (hadRowFocus) {
    const activeRow = $(`#editorTableBody .editor-string-row[data-idx="${origIdx}"]`);
    if (activeRow) activeRow.focus({ preventScroll: true });
  }

  const item = S.editor.strings[origIdx];
  if (!item) return;

  // Metadata
  const metaEl = $("#edMetaStringId");
  if (metaEl) metaEl.textContent = `${item.id} • Персонаж: ${item.speaker} ${item.file ? "• " + item.file : ""}`;

  // Original text with highlighted syntax (all engine tags)
  const origBox = $("#edOrigBox");
  if (origBox) {
    origBox.innerHTML = highlightEditorTagsHtml(item.source) || `<span class="muted">— Пустая строка —</span>`;
  }

  // Textarea
  const area = $("#edTextarea");
  if (area) {
    area.value = item.translation || "";
    checkEditorTags();
  }

  // Context: Previous & Next strings in scene
  const contextList = $("#edContextList");
  if (contextList) {
    let ctxHtml = "";
    if (origIdx > 0) {
      const prev = S.editor.strings[origIdx - 1];
      ctxHtml += `<div class="context-snippet" role="button" tabindex="0" data-context-idx="${origIdx - 1}" style="cursor:pointer;"><b>${esc(prev.id)} [${esc(prev.speaker)}]:</b> ${esc(prev.source)}<div class="muted small" style="margin-top:2px;">${esc(prev.translation || "—")}</div></div>`;
    }
    ctxHtml += `<div class="context-snippet current"><b>${esc(item.id)} [${esc(item.speaker)}]:</b> ${esc(item.source)}</div>`;
    if (origIdx < S.editor.strings.length - 1) {
      const next = S.editor.strings[origIdx + 1];
      ctxHtml += `<div class="context-snippet" role="button" tabindex="0" data-context-idx="${origIdx + 1}" style="cursor:pointer;"><b>${esc(next.id)} [${esc(next.speaker)}]:</b> ${esc(next.source)}<div class="muted small" style="margin-top:2px;">${esc(next.translation || "—")}</div></div>`;
    }
    contextList.innerHTML = ctxHtml;
    contextList.querySelectorAll("[data-context-idx]").forEach((el) => {
      const contextIdx = Number(el.dataset.contextIdx);
      el.addEventListener("click", () => selectEditorRow(contextIdx));
      el.addEventListener("keydown", (event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          selectEditorRow(contextIdx);
        }
      });
    });
  }

  // AI Suggestions
  updateAiSuggestions(item);
}

const EDITOR_TAG_RE = /\{\{[^}]+\}\}|\{[^}]+\}|\[(?:[a-zA-Z_][a-zA-Z0-9_\.]*|\/[a-zA-Z][a-zA-Z0-9_]*|[a-zA-Z][a-zA-Z0-9_]*=[^\]\n]{1,32}|\d+)\]|<\/?[a-zA-Z][a-zA-Z0-9_]*(?:\s+[^<>\n]{0,40}|=[^<>\n]{0,40}|\/)?>|\\[a-zA-Z]{1,4}\[\d+(?:,\s*\d+)*\]|\\(?:[nrtVNCPIWGvcpwgi]\[?\d*\]?|[\.\|!><\{\}\\\$\^])|%(?:\([a-zA-Z0-9_]+\))?[-+0 #]*\d*(?:\.\d+)?[sdifuxXeEgGcr%]/g;
const KOTO_BROKEN_RE = /(?:<|&lt;)\s*x\s*_?\s*(\d+)\s*\/?\s*(?:>|&gt;)|(?:⟦|〖|【|\[\[|\[|<)\s*(?:KOTO|КОТО|KОТО|Кото|Kото|KKO|ККО|K\d{1,2})[_\-\s]*(\d+)\s*(?:⟧|〗|】|\]\]|\]|>)/gi;

function extractEditorTags(text) {
  return String(text || "").match(EDITOR_TAG_RE) || [];
}

function highlightEditorTagsHtml(rawSource) {
  const src = String(rawSource || "");
  if (!src) return "";
  let out = "";
  let last = 0;
  EDITOR_TAG_RE.lastIndex = 0;
  let m;
  while ((m = EDITOR_TAG_RE.exec(src)) !== null) {
    out += esc(src.slice(last, m.index));
    out += `<span class="ed-syntax-tag">${esc(m[0])}</span>`;
    last = EDITOR_TAG_RE.lastIndex;
  }
  out += esc(src.slice(last));
  return out;
}

function renderOrigTagsBar(src, cur) {
  const bar = $("#edOrigTagsBar");
  if (!bar) return;
  const origTags = extractEditorTags(src);
  if (!origTags.length) {
    bar.classList.add("hidden");
    bar.innerHTML = "";
    return;
  }
  bar.classList.remove("hidden");
  // Track multiset counts so repeated tags like \C[0] are checked accurately
  const curCounts = new Map();
  extractEditorTags(cur).forEach((t) => curCounts.set(t, (curCounts.get(t) || 0) + 1));

  bar.innerHTML = `<span class="orig-tags-hint" title="Клик по тегу заменит выделенный/ошибочный тег в переводе или вставит в курсор">Теги EN (клик — перенести):</span>` +
    origTags.map((t, i) => {
      const rem = curCounts.get(t) || 0;
      const present = rem > 0;
      if (present) curCounts.set(t, rem - 1);
      return `<button type="button" class="orig-tag-chip ${present ? "ok" : "missing"}" data-orig-tag-idx="${i}" title="${present ? "Тег найден в переводе (клик — вставить/заменить выделение)" : "Тег отсутствует в переводе! Клик — заменить ошибочный тег или вставить"}">${esc(t)}</button>`;
    }).join("");

  bar.querySelectorAll(".orig-tag-chip").forEach((btn) => {
    btn.addEventListener("click", () => {
      const idx = parseInt(btn.dataset.origTagIdx, 10);
      const tag = origTags[idx];
      const area = $("#edTextarea");
      if (!tag || !area) return;
      applySingleOrigTag(area, origTags, tag);
    });
  });
}

function applySingleOrigTag(area, origTags, tag) {
  const val = area.value || "";
  const selStart = area.selectionStart ?? val.length;
  const selEnd = area.selectionEnd ?? selStart;

  if (selEnd > selStart) {
    // 1. Replace explicit user selection with clicked original tag
    area.value = val.slice(0, selStart) + tag + val.slice(selEnd);
    area.selectionStart = area.selectionEnd = selStart + tag.length;
  } else {
    // 2. Replace first broken KOTO marker or unmatched tag in translation if present
    KOTO_BROKEN_RE.lastIndex = 0;
    const kotoMatch = KOTO_BROKEN_RE.exec(val);
    if (kotoMatch) {
      area.value = val.slice(0, kotoMatch.index) + tag + val.slice(kotoMatch.index + kotoMatch[0].length);
      area.selectionStart = area.selectionEnd = kotoMatch.index + tag.length;
    } else {
      const origCounts = new Map();
      origTags.forEach((t) => origCounts.set(t, (origCounts.get(t) || 0) + 1));
      let badSpan = null;
      EDITOR_TAG_RE.lastIndex = 0;
      let m;
      while ((m = EDITOR_TAG_RE.exec(val)) !== null) {
        const c = origCounts.get(m[0]) || 0;
        if (c > 0) origCounts.set(m[0], c - 1);
        else { badSpan = { start: m.index, end: m.index + m[0].length }; break; }
      }
      if (badSpan) {
        area.value = val.slice(0, badSpan.start) + tag + val.slice(badSpan.end);
        area.selectionStart = area.selectionEnd = badSpan.start + tag.length;
      } else {
        // 3. Insert at cursor
        area.value = val.slice(0, selStart) + tag + val.slice(selEnd);
        area.selectionStart = area.selectionEnd = selStart + tag.length;
      }
    }
  }
  area.focus();
  checkEditorTags();
}

function fixAllEditorTags(src, cur) {
  const origTags = extractEditorTags(src);
  if (!origTags.length) return cur;

  // Step 1: Restore any ⟦KOTO_n⟧ / 〖KOTOn〗 / [KOTOn] markers by index
  let fixed = String(cur || "").replace(KOTO_BROKEN_RE, (full, numStr) => {
    const idx = parseInt(numStr, 10);
    return Number.isFinite(idx) && idx < origTags.length ? origTags[idx] : full;
  });

  // Step 2: Check multiset diff between origTags and tags now in `fixed`
  const origCounts = new Map();
  origTags.forEach((t) => origCounts.set(t, (origCounts.get(t) || 0) + 1));
  const fixedCounts = new Map();
  extractEditorTags(fixed).forEach((t) => fixedCounts.set(t, (fixedCounts.get(t) || 0) + 1));

  const missing = [];
  const used = new Map();
  for (const t of origTags) {
    const u = used.get(t) || 0;
    if (u < (fixedCounts.get(t) || 0)) used.set(t, u + 1);
    else missing.push(t);
  }

  // Replace erroneous tags present in `fixed` (not in origCounts) in order with `missing` tags
  if (missing.length > 0) {
    const keepCounts = new Map(origCounts);
    let mIdx = 0;
    fixed = fixed.replace(EDITOR_TAG_RE, (tok) => {
      const rem = keepCounts.get(tok) || 0;
      if (rem > 0) {
        keepCounts.set(tok, rem - 1);
        return tok;
      }
      if (mIdx < missing.length) return missing[mIdx++];
      return tok;
    });
    // Prepend leading missing tags that start in EN before first word, append remaining trailing missing tags
    if (mIdx < missing.length) {
      const leftover = missing.slice(mIdx);
      const trimSrc = String(src || "").trimStart();
      if (leftover.length && trimSrc.startsWith(leftover[0]) && !fixed.trimStart().startsWith(leftover[0])) {
        fixed = leftover[0] + fixed;
        leftover.shift();
      }
      if (leftover.length) {
        fixed = fixed + leftover.join("");
      }
    }
  }
  return fixed;
}

function checkEditorTags() {
  const origIdx = S.editor.activeIndex;
  if (origIdx === -1 || !S.editor.strings[origIdx]) return;
  const item = S.editor.strings[origIdx];
  const area = $("#edTextarea");
  const badge = $("#edTagStatusBadge");
  const lenBadge = $("#edLenBadge");
  const fixBtn = $("#edFixTagsBtn");
  if (!area || !badge) return;

  const src = item.source || "";
  const cur = area.value || "";

  if (lenBadge) {
    const sLen = src.trim().length;
    const tLen = cur.trim().length;
    const ratio = sLen > 0 ? tLen / sLen : 1;
    const isTight = (item.kind === "ui" || item.kind === "choice" || item.speaker === "Интерфейс" || item.speaker === "Выбор");
    const overflow = tLen > 0 && isTight && sLen >= 4 && ratio > 1.45;
    lenBadge.className = "editor-tag-badge" + (overflow ? " warn" : "");
    lenBadge.textContent = overflow ? `⚠️ ${tLen} / ${sLen} симв.` : `${tLen} / ${sLen}`;
  }

  KOTO_BROKEN_RE.lastIndex = 0;
  const hasKotoMarker = KOTO_BROKEN_RE.test(cur);
  const srcTags = extractEditorTags(src);
  const curTags = extractEditorTags(cur);
  const same = (re) => (src.match(re) || []).sort().join(",") === (cur.match(re) || []).sort().join(",");
  const tagOk =
    !hasKotoMarker &&
    srcTags.slice().sort().join(",") === curTags.slice().sort().join(",") &&
    same(/\{[a-zA-Z0-9\=\#\_\-\/]+\}/g) &&
    same(/%(?:\([a-zA-Z0-9_]+\))?[-+0 #]*\d*(?:\.\d+)?[sdifuxXeEgGcr%]/g) &&
    same(/\\[a-zA-Z]{1,4}\[\d+(?:,\s*\d+)*\]|\\(?:[VvCcNnPpIiWwGg]\[\d+\]|[\.\|\^!><\{\}\$\\])/g) &&
    same(/<\/?[a-zA-Z][a-zA-Z0-9_]*(?:\s+[^<>\n]{0,40}|=[^<>\n]{0,40}|\/)?>/g) &&
    same(/\[(?:[a-zA-Z_][a-zA-Z0-9_\.]*|\/[a-zA-Z][a-zA-Z0-9_]*|[a-zA-Z][a-zA-Z0-9_]*=[^\]\n]{1,32}|\d+)\]/g);

  renderOrigTagsBar(src, cur);
  if (fixBtn) {
    fixBtn.classList.toggle("hidden", tagOk || srcTags.length === 0);
  }

  if (tagOk) {
    badge.className = "editor-tag-badge ok";
    badge.textContent = "✓ Теги и коды ОК";
  } else {
    const detail = hasKotoMarker
      ? "⚠️ Невосстановленный маркер KOTO"
      : ((Array.isArray(item.qa_issues) && item.qa_issues.length) ? `⚠️ ${item.qa_issues[0]}` : "⚠️ Несовпадение тегов/кодов!");
    badge.className = "editor-tag-badge warn";
    badge.textContent = detail;
  }
}

function updateEditorDirtyUi() {
  const badge = $("#editorDirtyBadge");
  if (badge) badge.classList.toggle("hidden", !S.editor.dirty);
  const saveBtn = $("#editorSaveBtn");
  if (saveBtn) {
    saveBtn.disabled = !S.editor.dirty || !!S.editor.saving;
    saveBtn.title = S.editor.saving ? "Сохранение…"
      : S.editor.dirty ? "Сохранить изменённую строку и применить к игре" : "Нет несохранённых изменений";
  }
}

function markEditorDirty() {
  S.editor.dirty = true;
  updateEditorDirtyUi();
}

async function saveActiveEditorString(showNotification = true) {
  const g = S.game || (S.lib && S.lib.current);
  const origIdx = S.editor.activeIndex;
  if (origIdx === -1 || !S.editor.strings[origIdx]) return;
  if (!S.editor.dirty) return true;
  if (S.editor.saving) return false;

  const item = S.editor.strings[origIdx];
  const area = $("#edTextarea");
  const newVal = area ? (area.value || "").trim() : "";
  const targetPath = S.editor.gameDir || (g && g.path) || (S.init && S.init.settings && S.init.settings.game_dir) || "";
  // After the await, this must still be the same game and the same row object
  // before we may commit UI state (and possibly clear the dirty flag).
  const sameEditorRow = () => (targetPath ? samePath(S.editor.gameDir || "", targetPath) : !S.editor.gameDir)
    && S.editor.strings[origIdx] === item;
  S.editor.saving = true;
  updateEditorDirtyUi();
  try {
    const res = await api().save_project_string(targetPath, item.raw_id, newVal);
    if (res && res.ok) {
      // A save of a row from a previous game is already persisted, but must not
      // touch the editor that is on screen now. Leave its dirty flag alone.
      if (!sameEditorRow()) return true;

      // Commit only after the backend confirmed the write; before that the row
      // still shows the saved translation while the textarea keeps the edit.
      item.translation = newVal;
      item.status = newVal ? "manual" : "empty";
      item.status_label = newVal ? "Ручной" : "Не переведено";
      // Re-render row in table
      const row = $(`#editorTableBody .editor-string-row[data-idx="${origIdx}"]`);
      if (row) {
        const tgtCol = row.querySelector(".ed-col-tgt");
        if (tgtCol) tgtCol.innerHTML = newVal ? esc(newVal) : `<span class="ed-col-tgt empty">— Не переведено —</span>`;
        const badgeCol = row.querySelector(".ed-status-badge");
        if (badgeCol) {
          badgeCol.className = `ed-status-badge ${item.status}`;
          badgeCol.textContent = item.status_label;
        }
      }
      // Clear dirty only if the user did not type anything else during the
      // await: same active row and the textarea still holds the exact saved value.
      const stillActive = S.editor.activeIndex === origIdx && S.editor.strings[origIdx] === item;
      const currentText = area && area.isConnected ? (area.value || "").trim() : null;
      if (stillActive && currentText === newVal) {
        S.editor.dirty = false;
      }
      updateEditorCounts();
      updateEditorDirtyUi();
      if (showNotification) toast(`Строка ${item.id} сохранена и применена!`);
      return true;
    } else {
      toast((res && res.error) || "Ошибка сохранения строки", true);
      return false;
    }
  } catch (err) {
    toast("Ошибка сохранения: " + (err && err.message ? err.message : err), true);
    return false;
  } finally {
    S.editor.saving = false;
    updateEditorDirtyUi();
  }
}

async function applyAndNextEditorString() {
  const beforeIdx = S.editor.activeIndex;
  const beforeDir = S.editor.gameDir;
  const beforeItem = S.editor.strings[beforeIdx];
  const saved = await saveActiveEditorString(false);
  if (saved === false) return;
  // The save may have finished after a reload/switch; don't continue navigating
  // inside a different game or row.
  if (S.editor.activeIndex !== beforeIdx || S.editor.gameDir !== beforeDir
    || S.editor.strings[beforeIdx] !== beforeItem) return;
  const curIdx = S.editor.activeIndex;
  const filtered = Array.isArray(S.editor.filtered) ? S.editor.filtered : [];
  const fPos = filtered.findIndex(x => x.idx === curIdx);
  if (fPos !== -1 && fPos < filtered.length - 1) {
    const nextIdx = filtered[fPos + 1].idx;
    selectEditorRow(nextIdx);
    const nextRowEl = $(`#editorTableBody .editor-string-row[data-idx="${nextIdx}"]`);
    if (nextRowEl) nextRowEl.scrollIntoView({ block: "nearest", behavior: "smooth" });
  } else if (filtered.length > 0 && fPos === -1) {
    selectEditorRow(filtered[0].idx);
  } else {
    toast("Достигнут конец списка отфильтрованных строк!");
  }
}

function updateAiSuggestions(item) {
  const v1 = $("#edAiVar1");
  const v2 = $("#edAiVar2");
  const regenBtn = $("#edRegenAiBtn");
  if (!item || !item.source) return;

  const bindPill = (pill, text) => {
    if (!pill) return;
    const tx = pill.querySelector(".ai-var-text");
    if (tx) tx.textContent = text || "—";
    pill.onclick = () => {
      if ($("#edTextarea") && text && text !== "Генерация…" && text !== "—") {
        $("#edTextarea").value = text;
        markEditorDirty();
        checkEditorTags();
      }
    };
  };

  bindPill(v1, item._aiPlayful || "Нажмите «Перегенерировать» для варианта AI");
  bindPill(v2, item._aiLiterary || (item.translation || "—"));

  if (regenBtn) {
    regenBtn.onclick = async () => {
      if (S.editor.activeIndex === -1) return;
      const curItem = S.editor.strings[S.editor.activeIndex];
      regenBtn.disabled = true;
      regenBtn.textContent = "Генерация…";
      bindPill(v1, "Генерация…");
      bindPill(v2, "Генерация…");
      try {
        const g = S.game || (S.lib && S.lib.current);
        const edPath = S.editor.gameDir || (g && g.path) || "";
        const r = await api().generate_ai_variations(curItem.source, $("#edTextarea") ? $("#edTextarea").value : (curItem.translation || ""), curItem.speaker || "", edPath);
        if (r && r.ok) {
          curItem._aiPlayful = r.playful;
          curItem._aiLiterary = r.literary;
          if (S.editor.strings[S.editor.activeIndex] === curItem) {
            bindPill(v1, r.playful);
            bindPill(v2, r.literary);
          }
          toast(r.live ? "Варианты AI сгенерированы!" : "Сформированы базовые варианты (активная LLM не отвечает)");
        } else {
          if (S.editor.strings[S.editor.activeIndex] === curItem) {
            bindPill(v1, curItem._aiPlayful || "Нажмите «Перегенерировать» для варианта AI");
            bindPill(v2, curItem._aiLiterary || (curItem.translation || "—"));
          }
          toast((r && r.error) || "Не удалось сгенерировать варианты", true);
        }
      } catch (e) {
        if (S.editor.strings[S.editor.activeIndex] === curItem) {
          bindPill(v1, curItem._aiPlayful || "Нажмите «Перегенерировать» для варианта AI");
          bindPill(v2, curItem._aiLiterary || (curItem.translation || "—"));
        }
        toast("Ошибка генерации: " + e, true);
      } finally {
        regenBtn.disabled = false;
        regenBtn.textContent = "Перегенерировать";
      }
    };
  }
}


// --- BIND NEW EVENTS ---
document.addEventListener("DOMContentLoaded", () => {
  const quietSettingsGrid = document.querySelector(".quiet-settings-grid");
  const settingsThemeCard = document.getElementById("settings-theme");
  if (quietSettingsGrid && settingsThemeCard) quietSettingsGrid.appendChild(settingsThemeCard);
  const settingsPanelIds = {
    interface: ["settings-interface"],
    files: ["settings-files"],
    translation: ["settings-translation"],
    performance: ["settings-performance"],
    additional: ["settings-theme"],
    updates: ["settings-updates"],
  };
  const settingsTabs = $$(".quiet-settings-nav [data-settings-tab]");
  const allSettingsPanels = $$("#page-settings .setting-group, #page-settings .theme-picker-card");
  function selectSettingsTab(key) {
    if (!settingsPanelIds[key]) key = "interface";
    allSettingsPanels.forEach((panel) => {
      panel.hidden = !settingsPanelIds[key].includes(panel.id);
      panel.setAttribute("role", "tabpanel");
    });
    settingsTabs.forEach((tab) => {
      const on = tab.dataset.settingsTab === key;
      tab.classList.toggle("active", on);
      tab.setAttribute("aria-selected", on ? "true" : "false");
      tab.tabIndex = on ? 0 : -1;
    });
  }
  settingsTabs.forEach((tab, index) => {
    tab.addEventListener("click", () => selectSettingsTab(tab.dataset.settingsTab));
    tab.addEventListener("keydown", (event) => {
      let next = null;
      if (event.key === "ArrowRight") next = (index + 1) % settingsTabs.length;
      else if (event.key === "ArrowLeft") next = (index - 1 + settingsTabs.length) % settingsTabs.length;
      else if (event.key === "Home") next = 0;
      else if (event.key === "End") next = settingsTabs.length - 1;
      if (next === null) return;
      event.preventDefault();
      settingsTabs[next].focus();
      selectSettingsTab(settingsTabs[next].dataset.settingsTab);
    });
  });
  selectSettingsTab("interface");

  const updateCheckBtn = $("#updateCheckBtn");
  if (updateCheckBtn) updateCheckBtn.addEventListener("click", () => checkUpdate(true));
  const updateInstallBtn = $("#updateInstallBtn");
  if (updateInstallBtn) updateInstallBtn.addEventListener("click", requestUpdateInstall);
  const updateReleaseBtn = $("#updateReleaseBtn");
  if (updateReleaseBtn) updateReleaseBtn.addEventListener("click", () => {
    const url = S.updateInfo && S.updateInfo.release_url;
    if (url) api().open_url(url);
  });

  const studioSpeedSource = document.getElementById("studioSpeedStat");
  const studioSpeedMirror = document.getElementById("studioRunSpeedStat");
  if (studioSpeedSource && studioSpeedMirror) {
    const syncStudioSpeed = () => { studioSpeedMirror.textContent = studioSpeedSource.textContent; };
    syncStudioSpeed();
    new MutationObserver(syncStudioSpeed).observe(studioSpeedSource, { childList: true, characterData: true, subtree: true });
  }

  // Queue events
  const qRun = $("#queueRunBtn");
  if (qRun) qRun.addEventListener("click", runQueue);
  const qStop = $("#queueStopBtn");
  if (qStop) qStop.addEventListener("click", async () => {
    if (!S.inQueue) return;
    qStop.disabled = true;
    try {
      await api().cancel_task();
      toast("Останавливаю очередь…");
    } catch (err) {
      qStop.disabled = false;
      toast("Не удалось остановить очередь: " + err, true);
    }
  });

  const qClear = $("#queueClearBtn");
  if (qClear) qClear.addEventListener("click", async () => {
    if (S.inQueue) return toast("Очередь выполняется — дождитесь завершения", true);
    await api().queue_clear();
    toast("Очередь очищена");
    loadQueue();
    updateQueueBadge();
  });

  const qShut = $("#queueShutdown");
  if (qShut) qShut.addEventListener("change", async (e) => {
    await api().queue_set_shutdown(e.target.checked);
  });

  // Glossary events
  $$("#glossaryScopeTabs [data-glossary-scope]").forEach((btn) => {
    btn.addEventListener("click", () => {
      if (glossaryScope === btn.dataset.glossaryScope) return;
      glossaryScope = btn.dataset.glossaryScope;
      glEditingId = null;
      $$("#glossaryScopeTabs [data-glossary-scope]").forEach((b) => {
        const on = b === btn;
        b.classList.toggle("active", on);
        b.setAttribute("aria-selected", on ? "true" : "false");
      });
      loadGlossary();
    });
  });

  const glAdd = $("#glAddBtn");
  if (glAdd) glAdd.addEventListener("click", async () => {
    const src = $("#glNewSource").value.trim();
    const tgt = $("#glNewTarget").value.trim();
    const cat = $("#glNewCat").value.trim();
    if (!src || !tgt) return toast("Заполните оригинал и перевод!", true);

    let r;
    if (glossaryScope === "project") {
      const g = currentGlossaryGame();
      if (!g) return toast("Сначала выберите игру в «Моих играх»!", true);
      r = await api().project_glossary_add(g.path, src, tgt);
    } else {
      r = await api().glossary_add(src, tgt, cat);
    }
    if (r && r.ok) {
      toast(r.message || "Термин добавлен!");
      $("#glNewSource").value = "";
      $("#glNewTarget").value = "";
      $("#glNewCat").value = "";
      loadGlossary();
    }
  });

  const glSearch = $("#glSearch");
  if (glSearch) glSearch.addEventListener("input", (e) => {
    const q = e.target.value.toLowerCase().trim();
    if (!q) {
      renderGlossaryRows(allGlossaryTerms);
      return;
    }
    const filtered = allGlossaryTerms.filter(t => 
      (t.source && t.source.toLowerCase().includes(q)) ||
      (t.target && t.target.toLowerCase().includes(q)) ||
      (t.category && t.category.toLowerCase().includes(q))
    );
    renderGlossaryRows(filtered);
  });

  const glImport = $("#glossaryImportBtn");
  if (glImport) glImport.addEventListener("click", async () => {
    const csvContent = prompt("Вставьте содержимое CSV / TSV (формат: Оригинал,Перевод,Категория):");
    if (!csvContent || !csvContent.trim()) return;
    const r = await api().glossary_import(csvContent, "csv");
    if (r && r.ok) {
      toast(`Импортировано терминов: ${r.added}`);
      loadGlossary();
    } else {
      toast((r && r.error) || "Ошибка импорта", true);
    }
  });

  const glExport = $("#glossaryExportBtn");
  if (glExport) glExport.addEventListener("click", async () => {
    const r = await api().glossary_export("csv");
    if (r && r.ok) {
      const blob = new Blob([r.content], { type: "text/csv;charset=utf-8;" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "glossary.csv";
      a.click();
      URL.revokeObjectURL(url);
      toast("Глоссарий экспортирован в glossary.csv");
    }
  });

  const glClear = $("#glossaryClearBtn");
  if (glClear) glClear.addEventListener("click", () => {
    if (!allGlossaryTerms.length) {
      toast("Глоссарий уже пуст");
      return;
    }
    if (glossaryScope === "project") {
      const g = currentGlossaryGame();
      if (!g) return toast("Сначала выберите игру в «Моих играх»!", true);
      confirmBox(
        "Очистить словарь этой игры?",
        `Будут удалены все ${allGlossaryTerms.length} терминов, сохранённых для этой игры. Общий словарь не изменится. Продолжить?`,
        async () => {
          const r = await api().project_glossary_clear(g.path);
          if (!r || !r.ok) return toast((r && r.error) || "Ошибка очистки", true);
          toast("Словарь этой игры очищен");
          loadGlossary();
        }
      );
      return;
    }
    confirmBox(
      "Очистить весь глоссарий?",
      `Будут безвозвратно удалены все ${allGlossaryTerms.length} терминов из словаря. Это действие нельзя отменить. Продолжить?`,
      async () => {
        await api().glossary_clear();
        toast("Глоссарий полностью очищен");
        loadGlossary();
      }
    );
  });

  const glApply = $("#glossaryApplyBtn");
  if (glApply) glApply.addEventListener("click", async () => {
    const g = S.game || S.lib.current;
    if (!g) return toast("Сначала выберите игру во вкладке «Мои игры»!", true);
    const r = await api().glossary_apply_to_project(g.path);
    if (r && r.ok) {
      toast(r.message || "Глоссарий применён!");
    } else {
      toast((r && r.error) || "Ошибка применения глоссария", true);
    }
  });

  // Fonts events
  const fApply = $("#fontApplyBtn");
  if (fApply) fApply.addEventListener("click", async () => {
    const g = S.game || S.lib.current;
    if (!g) return toast("Сначала выберите игру во вкладке «Мои игры»!", true);
    const r = await api().font_fix(g.path);
    const msgEl = $("#fontStatusMsg");
    if (r && r.ok) {
      toast("Шрифт PT Sans успешно внедрён в игру!");
      if (msgEl) msgEl.textContent = (r.applied || []).join(" · ") || r.message;
      loadFontStatus();
    } else {
      toast((r && r.error) || "Ошибка установки шрифта", true);
    }
  });

  const fRestore = $("#fontRestoreBtn");
  if (fRestore) fRestore.addEventListener("click", async () => {
    const g = S.game || S.lib.current;
    if (!g) return toast("Сначала выберите игру во вкладке «Мои игры»!", true);
    const r = await api().font_restore(g.path);
    const msgEl = $("#fontStatusMsg");
    if (r && r.ok) {
      toast("Оригинальный шрифт восстановлен!");
      if (msgEl) msgEl.textContent = "Оригинальные настройки шрифтов восстановлены.";
      loadFontStatus();
    } else {
      toast((r && r.error) || "Ошибка восстановления шрифта", true);
    }
  });

  // ==========================================
  // KOTODAMA 4.5: QUICK ACTION BAR & MODALS
  // ==========================================
  const qExtract = $("#quickExtractTextBtn");
  if (qExtract) qExtract.addEventListener("click", extractProjectTextOnly);

  const qLore = $("#quickLoreScanBtn");
  if (qLore) qLore.addEventListener("click", openLoreScanner);

  const qExp = $("#quickExportPatchBtn");
  if (qExp) qExp.addEventListener("click", openExport);

  const qImg = $("#quickImageLocalizerBtn");
  if (qImg) qImg.addEventListener("click", openImageLocalizer);

  const qUrm = $("#quickUrmBtn");
  if (qUrm) {
    qUrm.addEventListener("click", async () => {
      const path = (S.game && S.game.path) || ($("#gamePath") ? $("#gamePath").textContent.trim() : "");
      if (!path) {
        toast("Сначала выберите игру", "warn");
        return;
      }
      try {
        const st = await api().urm_status(path);
        if (!st || !st.supported) {
          toast("Чит-мод URM поддерживается только для игр на движке Ren'Py", "warn");
          return;
        }
        const isInstalled = !!st.installed;
        confirmBox(
          isInstalled ? "Удалить чит-мод URM?" : "Установить чит-мод URM?",
          isInstalled
            ? "Удалить чит-мод URM (0x52_URM.rpa) из папки игры? Перевод и сохранения останутся нетронутыми."
            : "Установить русифицированный чит-мод URM в папку game/ этой игры?\n\nМеню мода вызывается по Alt+M прямо в игре (редактор переменных, подсказки к выборам, пропуск сцен).",
          async () => {
            const res = await api().urm_toggle(path, !isInstalled);
            if (res && res.ok) {
              toast(res.message, "ok");
              const r = await api().detect(path);
              // Another game may have been selected while URM was toggled/detected.
              if (r && r.ok && S.game && samePath(S.game.path, path)) {
                if (r.progress && r.progress.total && !r.russified) {}
                $("#gameChips").innerHTML = "";
                const chips = [`<span class="chip accent">${icon("gamepad")}${esc(r.engine)}</span>`];
                if (r.russified && r.intact === false) chips.push(`<span class="chip warn">${icon("alert")}Перевод слетел после обновления игры</span>`);
                else if (r.russified) chips.push(`<span class="chip ok">${icon("check")}Уже русифицирована</span>`);
                if (!isInstalled) chips.push(`<span class="chip ok" id="chipUrm" title="Чит-меню доступно в игре по Alt+M">${icon("gear")}Чит-мод URM</span>`);
                $("#gameChips").innerHTML = chips.join("");
              }
            } else {
              toast((res && res.error) || "Ошибка изменения чит-мода URM", "err");
            }
          }
        );
      } catch (err) {
        toast("Ошибка обращения к API: " + err, "err");
      }
    });
  }

  // Age Rating Selector
  async function initAgeRating() {
    try {
      const r = await api().get_age_rating();
      if (r) {
        $$("#ageRatingPills .rating-pill").forEach(p => {
          const match = p.dataset.rating === r || (r === "pg13" && p.dataset.rating === "12+");
          p.classList.toggle("active", match);
        });
      }
    } catch (e) {}
  }
  initAgeRating();

  $$("#ageRatingPills .rating-pill").forEach(p => {
    p.addEventListener("click", async () => {
      const r = p.dataset.rating;
      $$("#ageRatingPills .rating-pill").forEach(pill => pill.classList.remove("active"));
      p.classList.add("active");
      await api().set_age_rating(r);
      toast(`Возрастной рейтинг установлен: ${r}`);
    });
  });

  // ==========================================
  // KOTODAMA 4.5: LORE SCANNER UI LOGIC
  // ==========================================
  let allScannedLore = [];

  async function openLoreScanner() {
    const g = S.game || (S.lib && S.lib.current);
    if (!g) return toast("Сначала выберите игру!", true);

    $("#loreScanModal").classList.remove("hidden");
    $("#loreLoading").classList.remove("hidden");
    $("#loreEmpty").classList.add("hidden");
    $("#loreList").innerHTML = "";
    $("#loreSearch").value = "";
    allScannedLore = [];
    updateLoreSelectedCount();

    try {
      const res = await api().scan_lore(g.path);
      $("#loreLoading").classList.add("hidden");
      if (!res || !res.ok) {
        toast((res && res.error) || "Ошибка сканирования лора", true);
        $("#loreEmpty").classList.remove("hidden");
        return;
      }
      allScannedLore = res.terms || [];
      if (allScannedLore.length === 0) {
        $("#loreEmpty").classList.remove("hidden");
      } else {
        renderLoreList(allScannedLore);
      }
    } catch (err) {
      $("#loreLoading").classList.add("hidden");
      $("#loreEmpty").classList.remove("hidden");
      toast("Ошибка: " + err, true);
    }
  }

  function renderLoreList(terms) {
    const container = $("#loreList");
    container.innerHTML = "";
    if (!terms.length) {
      container.innerHTML = '<div style="text-align:center; padding: 24px; color: var(--muted);">Ничего не найдено по фильтру</div>';
      return;
    }

    terms.forEach((t, idx) => {
      const row = document.createElement("div");
      row.className = "lore-item-card";
      row.innerHTML = `
        <input type="checkbox" class="lore-check" data-idx="${idx}" ${t.approved ? "checked" : ""}>
        <div class="lore-orig" title="${esc(t.source)}">${esc(t.source)}</div>
        <input type="text" class="lore-input" data-idx="${idx}" value="${esc(t.target || '')}" placeholder="Русский перевод...">
        <div class="lore-badge">${esc(t.category || 'Имя')}</div>
        <div class="lore-count">${t.count > 0 ? t.count + 'x' : '—'}</div>
      `;

      const chk = row.querySelector(".lore-check");
      chk.addEventListener("change", (e) => {
        t.approved = e.target.checked;
        updateLoreSelectedCount();
      });

      const inp = row.querySelector(".lore-input");
      inp.addEventListener("input", (e) => {
        t.target = e.target.value.trim();
      });

      container.appendChild(row);
    });
    updateLoreSelectedCount();
  }

  function updateLoreSelectedCount() {
    const selCount = allScannedLore.filter(t => t.approved).length;
    const countEl = $("#loreSelectedCount");
    if (countEl) countEl.textContent = selCount;
    const applyBtn = $("#loreApplyBtn");
    if (applyBtn) applyBtn.disabled = selCount === 0;
  }

  const loreSearch = $("#loreSearch");
  if (loreSearch) {
    loreSearch.addEventListener("input", (e) => {
      const q = e.target.value.toLowerCase().trim();
      const filtered = allScannedLore.filter(t => 
        t.source.toLowerCase().includes(q) || (t.target && t.target.toLowerCase().includes(q))
      );
      renderLoreList(filtered);
    });
  }

  const loreSelAll = $("#loreSelectAll");
  if (loreSelAll) loreSelAll.addEventListener("click", () => {
    allScannedLore.forEach(t => t.approved = true);
    renderLoreList(allScannedLore);
  });

  const loreDeselAll = $("#loreDeselectAll");
  if (loreDeselAll) loreDeselAll.addEventListener("click", () => {
    allScannedLore.forEach(t => t.approved = false);
    renderLoreList(allScannedLore);
  });

  const loreApply = $("#loreApplyBtn");
  if (loreApply) loreApply.addEventListener("click", async () => {
    const g = S.game || (S.lib && S.lib.current);
    if (!g) return;
    const approved = allScannedLore.filter(t => t.approved && t.source && t.target);
    if (!approved.length) return toast("Не выбрано ни одного имени для сохранения", true);
    loreApply.disabled = true;
    try {
      const r = await api().apply_scanned_lore(g.path, approved);
      if (r && r.ok) {
        toast(r.message || `Добавлено ${r.added} имён в глоссарий!`);
        $("#loreScanModal").classList.add("hidden");
      } else {
        toast((r && r.error) || "Ошибка сохранения имён", true);
      }
    } catch (e) {
      toast("Ошибка: " + e, true);
    } finally {
      loreApply.disabled = false;
    }
  });

  // ==========================================
  // KOTODAMA 4.5: UI IMAGE LOCALIZER LOGIC
  // ==========================================
  let allScannedImages = [];

  async function openImageLocalizer() {
    const g = S.game || (S.lib && S.lib.current);
    if (!g) return toast("Сначала выберите игру!", true);

    $("#imageLocalizerModal").classList.remove("hidden");
    $("#imgLocLoading").classList.remove("hidden");
    $("#imgLocEmpty").classList.add("hidden");
    $("#imgLocList").innerHTML = "";
    $("#imgLocSearch").value = "";
    allScannedImages = [];
    updateImageSelectedCount();

    try {
      const res = await api().scan_ui_images(g.path);
      $("#imgLocLoading").classList.add("hidden");
      if (!res || !res.ok) {
        toast((res && res.error) || "Ошибка сканирования графики", true);
        $("#imgLocEmpty").classList.remove("hidden");
        return;
      }
      allScannedImages = (res.images || []).map(im => ({ ...im, selected: true }));
      if (allScannedImages.length === 0) {
        $("#imgLocEmpty").classList.remove("hidden");
      } else {
        renderImageList(allScannedImages);
      }
    } catch (err) {
      $("#imgLocLoading").classList.add("hidden");
      $("#imgLocEmpty").classList.remove("hidden");
      toast("Ошибка: " + err, true);
    }
  }

  function renderImageList(images) {
    const container = $("#imgLocList");
    container.innerHTML = "";
    if (!images.length) {
      container.innerHTML = '<div style="text-align:center; padding: 24px; color: var(--muted);">Кнопки не найдены</div>';
      return;
    }

    images.forEach((im, idx) => {
      const row = document.createElement("div");
      row.className = "imgloc-item-card";
      const dimText = (im.width && im.height) ? `${im.width}×${im.height}` : 'auto';
      row.innerHTML = `
        <input type="checkbox" class="imgloc-check" data-idx="${idx}" ${im.selected ? "checked" : ""}>
        <div class="imgloc-orig" title="${esc(im.rel_path)}">${esc(im.name)}</div>
        <input type="text" class="imgloc-input" data-idx="${idx}" value="${esc(im.ru_text || '')}" placeholder="Русский текст кнопки...">
        <div class="imgloc-badge">${dimText} ${im.has_backup ? '· бэкап есть' : ''}</div>
        <div class="lore-badge" style="color: var(--accent);">${esc(im.keyword)}</div>
      `;

      const chk = row.querySelector(".imgloc-check");
      chk.addEventListener("change", (e) => {
        im.selected = e.target.checked;
        updateImageSelectedCount();
      });

      const inp = row.querySelector(".imgloc-input");
      inp.addEventListener("input", (e) => {
        im.ru_text = e.target.value.trim();
      });

      container.appendChild(row);
    });
    updateImageSelectedCount();
  }

  function updateImageSelectedCount() {
    const selCount = allScannedImages.filter(im => im.selected).length;
    const countEl = $("#imgLocSelectedCount");
    if (countEl) countEl.textContent = selCount;
    const applyBtn = $("#imgLocApplyBtn");
    if (applyBtn) applyBtn.disabled = selCount === 0;
  }

  const imgLocSearch = $("#imgLocSearch");
  if (imgLocSearch) {
    imgLocSearch.addEventListener("input", (e) => {
      const q = e.target.value.toLowerCase().trim();
      const filtered = allScannedImages.filter(im => 
        im.rel_path.toLowerCase().includes(q) || im.keyword.toLowerCase().includes(q) || (im.ru_text && im.ru_text.toLowerCase().includes(q))
      );
      renderImageList(filtered);
    });
  }

  const imgRefresh = $("#imgLocRefreshBtn");
  if (imgRefresh) imgRefresh.addEventListener("click", openImageLocalizer);

  const imgRestore = $("#imgLocRestoreBtn");
  if (imgRestore) imgRestore.addEventListener("click", async () => {
    const g = S.game || (S.lib && S.lib.current);
    if (!g) return;
    confirmBox("Восстановить оригинальные кнопки?", "Все заменённые графические кнопки будут возвращены из резервной копии к английскому оригиналу.", async () => {
      try {
        const r = await api().restore_ui_images(g.path);
        if (r && r.ok) {
          toast(r.message || "Оригинальные изображения восстановлены!");
          openImageLocalizer();
        } else {
          toast((r && r.error) || "Ошибка восстановления изображений", true);
        }
      } catch (e) {
        toast("Ошибка: " + e, true);
      }
    });
  });

  const imgApply = $("#imgLocApplyBtn");
  if (imgApply) imgApply.addEventListener("click", async () => {
    const g = S.game || (S.lib && S.lib.current);
    if (!g) return;
    const selected = allScannedImages.filter(im => im.selected && im.ru_text);
    if (!selected.length) return toast("Не выбрано ни одной кнопки для замены", true);
    imgApply.disabled = true;
    try {
      const r = await api().localize_ui_images(g.path, selected);
      if (r && r.ok) {
        toast(r.message || "Кнопки успешно локализованы!");
        openImageLocalizer();
      } else {
        toast((r && r.error) || "Ошибка локализации графики", true);
      }
    } catch (e) {
      toast("Ошибка: " + e, true);
    } finally {
      imgApply.disabled = false;
    }
  });



  // Bind String Studio UI Events
  const edArea = $("#edTextarea");
  if (edArea) {
    edArea.addEventListener("input", () => {
      markEditorDirty();
      checkEditorTags();
    });
    edArea.addEventListener("keydown", (e) => {
      if (e.ctrlKey && e.key === "Enter") {
        e.preventDefault();
        applyAndNextEditorString();
      }
      if (e.ctrlKey && (e.key === "s" || e.key === "S" || e.code === "KeyS")) {
        e.preventDefault();
        saveActiveEditorString(true);
      }
    });
  }

  const edSave = $("#editorSaveBtn");
  if (edSave) edSave.addEventListener("click", () => saveActiveEditorString(true));

  const edNext = $("#edApplyNextBtn");
  if (edNext) edNext.addEventListener("click", applyAndNextEditorString);

  const edFixTags = $("#edFixTagsBtn");
  if (edFixTags) edFixTags.addEventListener("click", () => {
    const origIdx = S.editor.activeIndex;
    if (origIdx === -1 || !S.editor.strings[origIdx] || !edArea) return;
    const item = S.editor.strings[origIdx];
    const fixed = fixAllEditorTags(item.source || "", edArea.value || "");
    if (fixed !== edArea.value) {
      edArea.value = fixed;
      markEditorDirty();
      checkEditorTags();
      toast("Оригинальные теги из EN восстановлены!");
    } else {
      toast("Теги уже совпадают или требуют ручной расстановки");
    }
    edArea.focus();
  });

  const edCopy = $("#edCopyOrigBtn");
  if (edCopy) edCopy.addEventListener("click", () => {
    const origIdx = S.editor.activeIndex;
    if (origIdx !== -1 && S.editor.strings[origIdx] && edArea) {
      edArea.value = S.editor.strings[origIdx].source;
      markEditorDirty();
      checkEditorTags();
    }
  });

  // Quick tag insertion
  $$(".tag-insert-btn[data-tag-open]").forEach(btn => {
    btn.addEventListener("click", () => {
      const openTag = btn.dataset.tagOpen || "";
      const closeTag = btn.dataset.tagClose || "";
      if (!edArea) return;
      const start = edArea.selectionStart;
      const end = edArea.selectionEnd;
      const sel = edArea.value.substring(start, end);
      const replacement = openTag + sel + closeTag;
      edArea.value = edArea.value.substring(0, start) + replacement + edArea.value.substring(end);
      markEditorDirty();
      edArea.focus();
      checkEditorTags();
    });
  });

  // Pagination & Retranslate filtered in String Studio
  if ($("#edPrevPageBtn")) {
    $("#edPrevPageBtn").addEventListener("click", () => {
      if (S.editor.page > 0) {
        S.editor.page--;
        renderEditorTable(false);
        syncEditorSelectionToVisiblePage();
      }
    });
  }
  if ($("#edNextPageBtn")) {
    $("#edNextPageBtn").addEventListener("click", () => {
      const pageSize = S.editor.pageSize || 150;
      const maxPage = Math.max(0, Math.ceil((S.editor.filtered || []).length / pageSize) - 1);
      if (S.editor.page < maxPage) {
        S.editor.page++;
        renderEditorTable(false);
        syncEditorSelectionToVisiblePage();
      }
    });
  }
  if ($("#editorImportMissedBtn")) {
    $("#editorImportMissedBtn").addEventListener("click", async () => {
      if (S.busy) return toast("Дождитесь завершения текущей задачи", true);
      const targetGamePath = S.editor.gameDir || (S.game && S.game.path) || "";
      if (!targetGamePath) return toast("Сначала выберите игру во вкладке «Русификация»", true);
      try {
        const res = await api().import_missed_strings(targetGamePath);
        if (!res || !res.ok) {
          toast((res && res.error) || "Не удалось проверить kotodama_missed.json", true);
          return;
        }
        const pendingIds = Array.isArray(res.pending_ids) ? res.pending_ids : [];
        if (res.added > 0) await loadStringEditor(targetGamePath);
        if (!pendingIds.length) {
          toast(res.message || "Пропущенных экранных строк не найдено");
          return;
        }
        confirmBox(
          "Найдены пропущенные строки из игры",
          `${res.message || ""}\n\nЗапустить AI-доперевод этих ${pendingIds.length} строк и сразу обновить перевод в игре?`,
          async () => {
            if (!S.game || !samePath(S.game.path, targetGamePath)) {
              const detected = await detectGame(targetGamePath, true);
              if (!detected || !S.game || !samePath(S.game.path, targetGamePath)) return;
            }
            if (!S.game || !samePath(S.game.path, targetGamePath)) return;
            showPage("main");
            await start({ target_ids: pendingIds, reuse: true }, targetGamePath);
          }
        );
      } catch (err) {
        toast("Ошибка импорта из игры: " + err, true);
      }
    });
  }
  if ($("#editorRetranslateBtn")) {
    $("#editorRetranslateBtn").addEventListener("click", async () => {
      if (S.busy) return toast("Дождитесь завершения текущей задачи", true);
      const targets = (S.editor.filtered || []).filter(x => x.status === "empty" || x.status === "error");
      const targetIds = targets.map(x => x.raw_id).filter(Boolean);
      if (!targetIds.length) return toast("Нет непереведённых строк или строк с ошибками тегов в текущем фильтре");
      const targetGamePath = S.editor.gameDir || (S.game && S.game.path) || "";
      if (!targetGamePath) {
        toast("Сначала выберите игру во вкладке «Русификация»", true);
        return;
      }
      if (!S.game || !samePath(S.game.path, targetGamePath)) {
        const detected = await detectGame(targetGamePath, true);
        if (!detected || !S.game || !samePath(S.game.path, targetGamePath)) return;
      }
      // Final synchronous recheck: start() must not run for a different selection.
      if (!S.game || !samePath(S.game.path, targetGamePath)) return;
      showPage("main");
      await start({ target_ids: targetIds, reuse: true }, targetGamePath);
    });
  }

  // Tabs filtering
  $$(".editor-tab").forEach(tab => {
    tab.addEventListener("click", () => {
      $$(".editor-tab").forEach(t => {
        const active = t === tab;
        t.classList.toggle("active", active);
        t.setAttribute("aria-selected", active ? "true" : "false");
      });
      S.editor.filter = tab.dataset.filter || "all";
      renderEditorTable(true);
      syncEditorSelectionToVisiblePage();
    });
  });

  // Speaker selection
  const edSpk = $("#editorSpeakerSelect");
  if (edSpk) {
    edSpk.addEventListener("change", (e) => {
      S.editor.speaker = e.target.value;
      renderEditorTable(true);
      syncEditorSelectionToVisiblePage();
    });
  }

  // Search input
  const edSearch = $("#editorSearchInput");
  const edClearSearch = $("#editorClearSearch");
  if (edSearch) {
    edSearch.addEventListener("input", (e) => {
      S.editor.search = e.target.value;
      if (edClearSearch) edClearSearch.classList.toggle("hidden", !e.target.value);
      renderEditorTable(true);
      syncEditorSelectionToVisiblePage();
    });
  }
  if (edClearSearch) {
    edClearSearch.addEventListener("click", () => {
      if (edSearch) edSearch.value = "";
      S.editor.search = "";
      edClearSearch.classList.add("hidden");
      renderEditorTable(true);
      syncEditorSelectionToVisiblePage();
    });
  }

  // Batch Replace Modal
  const batchBtn = $("#editorBatchReplaceBtn");
  const batchModal = $("#batchReplaceModal");
  if (batchBtn && batchModal) {
    batchBtn.addEventListener("click", () => {
      batchModal.classList.remove("hidden");
      $("#batchFindInput").value = "";
      $("#batchReplaceInput").value = "";
      $("#batchFindInput").focus();
    });
  }

  const batchExec = $("#batchExecuteBtn");
  if (batchExec) {
    const batchText = $("#confirmText");
    if (batchText) batchText.style.whiteSpace = "pre-line";
    batchExec.addEventListener("click", async () => {
      const g = S.game || (S.lib && S.lib.current);
      const targetPath = S.editor.gameDir || (g && g.path) || (S.init && S.init.settings && S.init.settings.game_dir) || "";
      const findText = $("#batchFindInput").value.trim();
      const replaceText = $("#batchReplaceInput").value;
      const matchCase = $("#batchMatchCase") ? $("#batchMatchCase").checked : false;

      if (!findText) return toast("Введите текст для поиска!", true);

      if (batchExec.disabled) return;
      batchExec.disabled = true;
      try {
        const preview = await api().batch_replace_preview(targetPath, findText, replaceText, matchCase);
        if (!preview || !preview.ok) {
          toast((preview && preview.error) || "Ошибка предварительного просмотра", true);
          return;
        }
        if (!preview.replaced_count) {
          toast("Совпадений не найдено — проект и игра не изменены.", true);
          return;
        }
        const samples = (preview.samples || []).map((s) =>
          `${s.number}. ${s.id}${s.manual ? " · ручная строка" : ""}\n   ${s.before}\n   → ${s.after}`
        ).join("\n");
        const manual = preview.manual_affected ? `\nИз них ручных строк: ${preview.manual_affected}.` : "";
        const more = preview.truncated ? "\nПоказаны только первые 5 совпадений." : "";
        const text = `Будет изменено строк: ${preview.replaced_count}.${manual}${more}\n\n${samples || "Примеры недоступны."}\n\nБудет сохранён project.json и изменения будут внедрены в игру. Продолжить?`;
        confirmBox(`Применить пакетную замену в ${preview.replaced_count} строках?`, text, async () => {
          try {
            batchExec.disabled = true;
            const res = await api().batch_replace_strings(targetPath, findText, replaceText, true, matchCase, true, preview.replaced_count);
            if (res && res.ok) {
              toast(`Успешно заменено в ${res.replaced_count} строках!`);
              if (batchModal) batchModal.classList.add("hidden");
              loadStringEditor(targetPath);
            } else {
              toast((res && res.error) || "Ошибка пакетной замены", true);
            }
          } catch (err) {
            toast("Ошибка замены: " + err, true);
          } finally {
            batchExec.disabled = false;
          }
        });
      } catch (err) {
        toast("Ошибка предварительного просмотра: " + err, true);
      } finally {
        batchExec.disabled = false;
      }
    });
  }

  // Export CSV
  const edExp = $("#editorExportBtn");
  if (edExp) {
    edExp.addEventListener("click", async () => {
      if (!S.editor.strings.length) return toast("Нет строк для экспорта!", true);
      const targetGamePath = S.editor.gameDir || (S.game && S.game.path) || "";
      if (!targetGamePath) return toast("Сначала выберите игру!", true);
      try {
        const res = await api().export_project_csv(targetGamePath);
        if (res && res.ok) {
          toast(res.message || `Экспортировано в ${res.path}`);
        } else {
          toast((res && res.error) || "Не удалось экспортировать CSV", true);
        }
      } catch (err) {
        toast("Ошибка экспорта CSV: " + err, true);
      }
    });
  }

  // Import CSV (export format)
  const edImpCsv = $("#editorImportCsvBtn");
  if (edImpCsv) {
    edImpCsv.addEventListener("click", async () => {
      const targetGamePath = S.editor.gameDir || (S.game && S.game.path) || "";
      if (!targetGamePath) return toast("Сначала выберите игру!", true);
      try {
        const res = await api().import_project_csv(targetGamePath);
        if (res && res.cancelled) return;
        if (res && res.ok) {
          toast(res.message || `Импортировано строк: ${res.updated}`);
          loadStringEditor(targetGamePath);
        } else {
          toast((res && res.error) || "Не удалось импортировать CSV", true);
        }
      } catch (err) {
        toast("Ошибка импорта CSV: " + err, true);
      }
    });
  }

  // Initial badge check
  setTimeout(updateQueueBadge, 1500);

  // Sync Kitsu mascot visibility from preference
  if (localStorage.getItem("kotodama_show_kitsu") === "false" && $("#kitsuMascotCard")) {
    $("#kitsuMascotCard").classList.add("hidden");
  }
});

// ==========================================
// TM MANAGER (Translation Memory Browser)
// ==========================================
let _tmDebounce = null;
let _tmPage = 0;
let _tmTotal = 0;
const TM_PAGE_SIZE = 80;

async function openTmManager() {
  const modal = $("#tmManagerModal");
  if (!modal) return;
  modal.classList.remove("hidden");
  _tmPage = 0;
  try {
    const st = await api().tm_stats();
    if (st && st.ok) {
      $("#tmStatsSummary").textContent = `Записей в базе: ${(st.total || 0).toLocaleString("ru-RU")} · Размер БД: ${st.size_mb} МБ`;
      const sel = $("#tmNsFilter");
      if (sel) {
        sel.innerHTML = `<option value="all">Все пространства (${(st.namespaces || []).length})</option>` +
          (st.namespaces || []).map(x => `<option value="${esc(x.ns)}">${esc(x.ns)} (${x.count})</option>`).join("");
        sel.onchange = () => { _tmPage = 0; loadTmRows(); };
      }
    }
  } catch (e) {}

  const sInp = $("#tmSearchInput");
  if (sInp) {
    sInp.oninput = () => {
      clearTimeout(_tmDebounce);
      _tmDebounce = setTimeout(() => { _tmPage = 0; loadTmRows(); }, 250);
    };
  }
  const prevBtn = $("#tmPrevBtn");
  if (prevBtn) {
    prevBtn.onclick = () => {
      if (_tmPage > 0) {
        _tmPage--;
        loadTmRows();
      }
    };
  }
  const nextBtn = $("#tmNextBtn");
  if (nextBtn) {
    nextBtn.onclick = () => {
      const maxPage = Math.max(0, Math.ceil(_tmTotal / TM_PAGE_SIZE) - 1);
      if (_tmPage < maxPage) {
        _tmPage++;
        loadTmRows();
      }
    };
  }
  const clrBtn = $("#tmClearNsBtn");
  if (clrBtn) {
    clrBtn.onclick = () => {
      const ns = $("#tmNsFilter") ? $("#tmNsFilter").value : "all";
      if (!ns || ns === "all") return toast("Выберите конкретный namespace в списке выше!", true);
      confirmBox("Очистить namespace в памяти?", `Все кэшированные строки для «${ns}» будут удалены.`, async () => {
        const r = await api().tm_clear_namespace(ns);
        toast(r && r.ok ? `Удалено записей: ${r.deleted}` : "Ошибка очистки");
        openTmManager();
      });
    };
  }
  await loadTmRows();
}

async function loadTmRows() {
  const body = $("#tmTableBody");
  const infoEl = $("#tmPageInfo");
  const prevBtn = $("#tmPrevBtn");
  const nextBtn = $("#tmNextBtn");
  if (!body) return;
  const q = $("#tmSearchInput") ? $("#tmSearchInput").value : "";
  const ns = $("#tmNsFilter") ? $("#tmNsFilter").value : "all";
  body.innerHTML = `<div class="muted small" style="padding:20px; text-align:center;">Загрузка записей…</div>`;
  try {
    const r = await api().tm_search(q, ns, TM_PAGE_SIZE, _tmPage * TM_PAGE_SIZE);
    if (!r || !r.ok) {
      body.innerHTML = `<div class="muted small" style="padding:20px;">${esc((r && r.error) || "Ошибка")}</div>`;
      return;
    }
    _tmTotal = r.total != null ? Number(r.total) : r.rows.length;
    const totalPages = Math.max(1, Math.ceil(_tmTotal / TM_PAGE_SIZE));
    if (infoEl) infoEl.textContent = _tmTotal > 0 ? `Стр. ${_tmPage + 1} из ${totalPages} (${_tmTotal.toLocaleString("ru-RU")} записей)` : "0 записей";
    if (prevBtn) prevBtn.disabled = _tmPage <= 0;
    if (nextBtn) nextBtn.disabled = _tmPage >= totalPages - 1;
    if (!r.rows.length) {
      body.innerHTML = `<div class="muted small" style="padding:24px; text-align:center;">Ничего не найдено</div>`;
      return;
    }
    body.innerHTML = r.rows.map((row) => `
      <div class="list-row" style="align-items:flex-start; gap:10px; padding:10px; border-bottom:1px solid var(--border);">
        <div class="grow" style="min-width:0;">
          <div class="muted small mono" style="margin-bottom:4px;">${esc(row.ns)}</div>
          <div class="small" style="margin-bottom:6px; word-break:break-word;">${esc(row.src)}</div>
          <input type="text" class="tm-dst-input" value="${esc(row.dst)}" data-ns="${esc(row.ns)}" data-k="${esc(row.k)}" style="width:100%; padding:6px 8px; border-radius:6px; background:var(--bg); border:1px solid var(--border); color:var(--text);">
        </div>
        <div class="col gap-xs">
          <button class="btn sm primary tm-save-btn" data-ns="${esc(row.ns)}" data-k="${esc(row.k)}">Сохр.</button>
          <button class="btn ghost sm danger tm-del-btn" data-ns="${esc(row.ns)}" data-k="${esc(row.k)}">Удал.</button>
        </div>
      </div>
    `).join("");

    body.querySelectorAll(".tm-save-btn").forEach((b) => {
      b.onclick = async () => {
        const nsV = b.dataset.ns, kV = b.dataset.k;
        const inp = b.closest(".list-row").querySelector(".tm-dst-input");
        const ur = await api().tm_update(nsV, kV, inp ? inp.value : "");
        toast(ur && ur.ok ? "Запись TM обновлена" : "Ошибка", !(ur && ur.ok));
      };
    });
    body.querySelectorAll(".tm-del-btn").forEach((b) => {
      b.onclick = async () => {
        const dr = await api().tm_delete(b.dataset.ns, b.dataset.k);
        if (dr && dr.ok) {
          b.closest(".list-row").remove();
          toast("Удалено из памяти");
        }
      };
    });
  } catch (e) {
    body.innerHTML = `<div class="muted small" style="padding:20px;">${esc(String(e))}</div>`;
  }
}

// ==========================================
// COMMAND PALETTE (Ctrl+K)
// ==========================================
function openCommandPalette() {
  const modal = $("#cmdPaletteModal");
  const inp = $("#cmdPaletteInput");
  const listEl = $("#cmdPaletteList");
  if (!modal || !inp || !listEl) return;

  modal.classList.remove("hidden");
  inp.value = "";
  setTimeout(() => { inp.focus(); inp.select(); }, 20);
  listEl.setAttribute("role", "listbox");
  listEl.setAttribute("aria-label", "Результаты поиска");
  inp.setAttribute("aria-controls", "cmdPaletteList");
  inp.setAttribute("aria-expanded", "true");

  const actions = [
    { kind: "Команда", label: "Сканер лора и имён персонажей", run: () => { modal.classList.add("hidden"); openLoreScanner(); } },
    { kind: "Команда", label: "Пробный перевод (20 строк)", run: () => { modal.classList.add("hidden"); openPreview(0); } },
    { kind: "Команда", label: "Открыть Редактор строк (String Studio)", run: () => { modal.classList.add("hidden"); showPage("editor"); } },
    { kind: "Команда", label: "Открыть Глоссарий терминов", run: () => { modal.classList.add("hidden"); showPage("glossary"); } },
    { kind: "Команда", label: "Обзор Памяти переводов (TM)", run: () => { modal.classList.add("hidden"); openTmManager(); } },
    { kind: "Команда", label: "Открыть Настройки", run: () => { modal.classList.add("hidden"); showPage("settings"); } },
  ];

  let visibleItems = [];
  let activeIdx = 0;
  const paletteGlossary = [];
  const addGlossaryTerms = (terms) => {
    const seen = new Set(paletteGlossary.map((t) => `${t.source}\u0000${t.target}`));
    for (const term of terms || []) {
      const key = `${term.source}\u0000${term.target}`;
      if (term.source && !seen.has(key)) {
        seen.add(key);
        paletteGlossary.push(term);
      }
    }
  };
  addGlossaryTerms(Array.isArray(allGlossaryTerms) ? allGlossaryTerms : []);

  const setActive = (idx) => {
    if (!visibleItems.length) {
      activeIdx = -1;
      inp.removeAttribute("aria-activedescendant");
      return;
    }
    activeIdx = Math.max(0, Math.min(visibleItems.length - 1, idx));
    const buttons = listEl.querySelectorAll(".cmd-item");
    buttons.forEach((b, i) => {
      const on = i === activeIdx;
      b.setAttribute("aria-selected", on ? "true" : "false");
      b.style.background = on ? "rgba(255,255,255,0.08)" : "";
    });
    inp.setAttribute("aria-activedescendant", "cmdPaletteItem" + activeIdx);
    const activeButton = buttons[activeIdx];
    if (activeButton) activeButton.scrollIntoView({ block: "nearest" });
  };

  const renderCmd = (q) => {
    const query = (q || "").trim().toLowerCase();
    const items = [];

    actions.forEach(a => {
      if (!query || a.label.toLowerCase().includes(query)) items.push(a);
    });

    (S.lib && S.lib.games ? S.lib.games : []).forEach(g => {
      if (!g.hidden && (!query || String(g.title).toLowerCase().includes(query))) {
        items.push({
          kind: g.engine_title || "Игра",
          label: g.title,
          run: () => { modal.classList.add("hidden"); detectGame(g.path); showPage("main"); },
        });
      }
    });

    if (query && S.editor && Array.isArray(S.editor.strings)) {
      let strHits = 0;
      for (const st of S.editor.strings) {
        if (strHits >= 8) break;
        if ((st.source || "").toLowerCase().includes(query) || (st.translation || "").toLowerCase().includes(query)) {
          strHits++;
          items.push({
            kind: `Строка ${st.id}`,
            label: `${(st.source || "").slice(0, 60)} → ${(st.translation || "—").slice(0, 50)}`,
            run: () => { modal.classList.add("hidden"); S.editor.pendingSelectIdx = st.idx; showPage("editor"); },
          });
        }
      }
    }

    if (query && paletteGlossary.length) {
      let glossHits = 0;
      for (const term of paletteGlossary) {
        if (glossHits >= 8) break;
        const hay = `${term.source || ""} ${term.target || ""} ${term.category || ""}`.toLowerCase();
        if (!hay.includes(query)) continue;
        glossHits++;
        items.push({
          kind: "Глоссарий",
          label: `${term.source || ""} → ${term.target || ""}`,
          run: async () => {
            modal.classList.add("hidden");
            await showPage("glossary");
            const glSearch = $("#glSearch");
            if (glSearch) {
              glSearch.value = query;
              glSearch.dispatchEvent(new Event("input"));
            }
          },
        });
      }
    }

    visibleItems = items.slice(0, 18);
    listEl.innerHTML = visibleItems.length
      ? visibleItems.map((it, idx) => `<button type="button" role="option" aria-selected="${idx === 0}" class="btn ghost cmd-item" id="cmdPaletteItem${idx}" data-cidx="${idx}" style="justify-content:space-between; text-align:left; width:100%;">
          <span style="overflow:hidden; text-overflow:ellipsis; white-space:nowrap;">${esc(it.label)}</span>
          <span class="chip">${esc(it.kind)}</span>
        </button>`).join("")
      : `<div class="muted small" style="padding:14px; text-align:center;">Ничего не найдено</div>`;

    listEl.querySelectorAll(".cmd-item").forEach((b) => {
      b.onclick = () => visibleItems[+b.dataset.cidx].run();
    });
    setActive(0);
  };

  inp.oninput = () => renderCmd(inp.value);
  inp.onkeydown = (event) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActive(activeIdx + 1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActive(activeIdx - 1);
    } else if (event.key === "Enter" && visibleItems[activeIdx]) {
      event.preventDefault();
      visibleItems[activeIdx].run();
    }
  };
  api().glossary_list().then((r) => {
    if (!r || !r.ok) return;
    addGlossaryTerms(Array.isArray(r.terms) ? r.terms : []);
    if (!modal.classList.contains("hidden")) renderCmd(inp.value);
  }).catch(() => {});
  renderCmd("");
}
