(() => {
  "use strict";

  const $ = (selector) => document.querySelector(selector);
  const api = () => window.pywebview && window.pywebview.api;

  let lastCount = -1;
  let lastCountAt = 0;
  let inFlight = false;
  let toastTimer = 0;
  let collapsedKnown = false;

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
    document.body.classList.toggle("collapsed", collapsed);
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

  async function refresh() {
    if (inFlight || !api()) return;
    inFlight = true;
    try {
      const st = await api().overlay_status();
      if (!st) return;

      if (st.panel_collapsed != null && !collapsedKnown) {
        applyCollapsed(!!st.panel_collapsed);
        collapsedKnown = true;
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
    } catch (err) {
      console.warn("Kotodama Live panel:", err);
    } finally {
      inFlight = false;
    }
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
    if (collapse) collapse.addEventListener("click", () => {
      collapsedKnown = true;
      applyCollapsed(true);
      withApi((a) => a.overlay_panel_collapse(true));
    });

    const mini = $("#miniWidget");
    if (mini) mini.addEventListener("click", () => {
      collapsedKnown = true;
      applyCollapsed(false);
      withApi((a) => a.overlay_panel_collapse(false)).then(refresh);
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

  async function start() {
    if (!api()) {
      setTimeout(start, 100);
      return;
    }
    try {
      await api().overlay_panel_ready();
    } catch (err) {
      console.warn("Kotodama Live panel:", err);
    }
    await refresh();
    setInterval(refresh, 600);
  }

  bind();
  start();
})();
