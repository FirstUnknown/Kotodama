(() => {
  "use strict";

  const $ = (selector) => document.querySelector(selector);
  const api = () => window.pywebview && window.pywebview.api;

  const POLL_MS = 600;
  const POLL_MAX_MS = 8000;
  const CONNECT_MS = 200;
  const CONNECT_MAX_MS = 5000;

  let lastCount = -1;
  let lastCountAt = 0;
  let inFlight = false;
  let toastTimer = 0;
  let lastPollErrorAt = 0;

  let pollTimer = 0;
  let pollDelay = POLL_MS;
  let connectTimer = 0;
  let connectDelay = CONNECT_MS;
  let sessionStarted = false;

  // Collapse is applied optimistically, then reconciled with overlay_status.
  // While a click is in flight, or a poll started before it, server state must
  // not undo the user's choice.
  let collapseInFlight = false;
  let collapsePending = null;
  let collapseEpoch = 0;
  let lastServerCollapsed = document.body.classList.contains("collapsed");

  const setText = (selector, text) => {
    const el = $(selector);
    if (el) el.textContent = text;
  };

  function formatMs(ms) {
    if (!ms) return "—";
    if (ms < 1000) return (Math.round(ms / 10) / 100).toFixed(2).replace(".", ",") + " с";
    return (Math.round(ms / 100) / 10).toFixed(1).replace(".", ",") + " с";
  }

  function applyCollapsed(collapsed) {
    const next = !!collapsed;
    const was = document.body.classList.contains("collapsed");
    if (was === next) return;
    const active = document.activeElement;
    document.body.classList.toggle("collapsed", next);
    // Hiding a focused control drops focus onto <body>. Hand it to the control
    // that becomes visible instead.
    if (next) {
      if (active && active.closest && active.closest("#controlPanel")) {
        setTimeout(() => {
          if (!document.body.classList.contains("collapsed")) return;
          const mini = $("#miniWidget");
          if (mini) mini.focus();
        }, 0);
      }
    } else if (active === $("#miniWidget")) {
      setTimeout(() => {
        if (document.body.classList.contains("collapsed")) return;
        const collapse = $("#collapseBtn");
        if (collapse) collapse.focus();
      }, 0);
    }
  }

  function flash(text, isError = false) {
    const toast = $("#panelToast");
    if (!toast) return;
    toast.textContent = text;
    toast.classList.toggle("error", !!isError);
    toast.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toast.classList.remove("show"), 1900);
  }

  function notePollError(err) {
    console.warn("Kotodama Live panel:", err);
    setText("#panelLast", "Нет связи с Kotodama");
    setText("#miniState", "Нет связи с Kotodama");
    const now = Date.now();
    if (now - lastPollErrorAt < 4000) return;
    lastPollErrorAt = now;
    flash("Нет связи с Kotodama — переподключаюсь…", true);
  }

  async function refresh() {
    if (inFlight) return null;
    if (!api()) {
      notePollError("API недоступен");
      return false;
    }
    inFlight = true;
    const epoch = collapseEpoch;
    try {
      const st = await api().overlay_status();
      if (!st) return false;

      if (st.panel_collapsed != null && epoch === collapseEpoch) {
        lastServerCollapsed = !!st.panel_collapsed;
        if (!collapseInFlight && collapsePending === null) applyCollapsed(lastServerCollapsed);
      }

      const settings = st.settings || {};
      const keys = {
        toggle: settings.live_hotkey_toggle || "Alt+T",
        now: settings.live_hotkey_now || "Alt+Y",
        region: settings.live_hotkey_region || "Alt+R",
      };
      setText("#hkToggle", keys.toggle);
      setText("#hkNow", keys.now);
      setText("#hkRegion", keys.region);

      const game = st.game || null;
      setText("#panelGameTitle", game && game.title ? game.title : "Окно игры");
      setText("#regionLabel", game && game.region ? "Изменить область" : "Область текста");

      const paused = !!st.paused;
      setText("#toggleTranslateLabel", paused ? "Показать перевод" : "Скрыть перевод");
      setText("#panelLiveLabel", paused ? "ПАУЗА" : "LIVE");
      const live = $("#panelLive");
      if (live) live.classList.toggle("paused", paused);
      setText("#miniState", paused ? `Пауза · ${keys.toggle} показать` : `Live · ${keys.toggle} скрыть`);

      const count = Number(st.count || 0);
      if (count !== lastCount) {
        lastCount = count;
        lastCountAt = count > 0 ? Date.now() : 0;
      }
      if (count > 0 && lastCountAt) {
        const age = Math.max(0, Math.round((Date.now() - lastCountAt) / 100) / 10);
        setText("#panelLast", `Последний перевод ${age.toFixed(1).replace(".", ",")} с назад`);
      } else {
        setText("#panelLast", "Ожидание первого перевода");
      }

      const speed = st.speed || {};
      if (speed.ocr_ms || speed.translate_ms) {
        setText("#panelPerf", `OCR ${formatMs(speed.ocr_ms)} · перевод ${formatMs(speed.translate_ms)}`);
      } else {
        setText("#panelPerf", "OCR — · перевод —");
      }
      return true;
    } catch (err) {
      notePollError(err);
      return false;
    } finally {
      inFlight = false;
    }
  }

  async function flushCollapse() {
    if (collapseInFlight || collapsePending === null) return;
    collapseInFlight = true;
    const desired = collapsePending;
    collapsePending = null;
    try {
      const r = await api().overlay_panel_collapse(desired);
      if (!r || !r.ok) throw new Error((r && r.error) || "Не удалось изменить панель");
      lastServerCollapsed = typeof r.collapsed === "boolean" ? r.collapsed : desired;
    } catch (err) {
      console.warn("Kotodama Live panel:", err);
      flash("Не удалось изменить панель", true);
    } finally {
      collapseInFlight = false;
      collapseEpoch++;
      if (collapsePending !== null) {
        applyCollapsed(collapsePending);
        flushCollapse();
      } else {
        applyCollapsed(lastServerCollapsed);
      }
    }
  }

  function setCollapsed(desired) {
    if (!api()) {
      flash("Нет связи с Kotodama", true);
      return;
    }
    collapsePending = desired;
    collapseEpoch++;
    applyCollapsed(desired);
    flushCollapse();
  }

  async function withApi(action) {
    if (!api()) {
      flash("Нет связи с Kotodama", true);
      return;
    }
    try {
      await action(api());
    } catch (err) {
      console.warn("Kotodama Live panel:", err);
      flash("Нет связи с Kotodama", true);
    }
  }

  function bind() {
    const collapse = $("#collapseBtn");
    if (collapse) collapse.addEventListener("click", () => setCollapsed(true));

    const mini = $("#miniWidget");
    if (mini) mini.addEventListener("click", () => {
      setCollapsed(false);
      refresh();
    });

    const toggle = $("#toggleTranslateBtn");
    if (toggle) toggle.addEventListener("click", () => withApi(async (a) => {
      const r = await a.overlay_cmd("toggle");
      if (!r || !r.ok) return flash((r && r.error) || "Live-перевод не запущен", true);
      await refresh();
    }));

    const now = $("#nowBtn");
    if (now) now.addEventListener("click", () => withApi(async (a) => {
      const r = await a.overlay_cmd("now");
      flash(r && r.ok ? "Перевожу сейчас…" : (r && r.error) || "Live-перевод не запущен", !(r && r.ok));
    }));

    const region = $("#regionBtn");
    if (region) region.addEventListener("click", () => withApi(async (a) => {
      const r = await a.overlay_cmd("region");
      flash(r && r.ok ? "Выделите область в окне игры" : (r && r.error) || "Live-перевод не запущен", !(r && r.ok));
    }));

    const settings = $("#settingsBtn");
    if (settings) settings.addEventListener("click", () => withApi((a) => a.overlay_panel_open_settings()));
  }

  async function poll() {
    const ok = await refresh();
    clearTimeout(pollTimer);
    if (ok === false) pollDelay = Math.min(POLL_MAX_MS, Math.max(1000, pollDelay * 2));
    else pollDelay = POLL_MS;
    pollTimer = setTimeout(poll, pollDelay);
  }

  async function start() {
    if (sessionStarted) return;
    if (!api()) {
      connectDelay = Math.min(CONNECT_MAX_MS, Math.round(connectDelay * 1.8));
      setText("#panelLast", "Подключение к Kotodama…");
      clearTimeout(connectTimer);
      connectTimer = setTimeout(start, connectDelay);
      return;
    }
    sessionStarted = true;
    clearTimeout(connectTimer);
    try {
      await api().overlay_panel_ready();
    } catch (err) {
      console.warn("Kotodama Live panel:", err);
      notePollError(err);
    }
    pollDelay = await refresh() === false ? 1000 : POLL_MS;
    clearTimeout(pollTimer);
    pollTimer = setTimeout(poll, pollDelay);
  }

  bind();
  start();
})();
