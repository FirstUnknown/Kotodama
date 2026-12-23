use std::fs;
use std::path::Path;

use anyhow::{bail, Result};

fn add_plugin_entry(raw: &str, plugin_name: &str, entry_json: &str) -> Option<String> {
    if raw.contains(&format!("\"name\":\"{plugin_name}\"")) {
        return None;
    }
    let var_pos = raw.find("var $plugins")?;
    let bracket_rel = raw[var_pos..].find('[')?;
    let lb = var_pos + bracket_rel;
    let rb = raw.rfind(']')?;
    let has_items = !raw[lb + 1..rb].trim().is_empty();
    let comma = if has_items { "," } else { "" };
    Some(format!(
        "{}{}{}\n{}",
        raw[..rb].trim_end(),
        comma,
        entry_json,
        &raw[rb..]
    ))
}

fn remove_plugin_entry(raw: &str, plugin_name: &str) -> Option<String> {
    let needle = format!("\"name\":\"{plugin_name}\"");
    if !raw.contains(&needle) {
        return None;
    }
    if let Some(var_pos) = raw.find("var $plugins")
        && let Some(lb_rel) = raw[var_pos..].find('[')
        && let Some(rb) = raw.rfind(']')
    {
        let lb = var_pos + lb_rel;
        if rb > lb
            && let Ok(serde_json::Value::Array(items)) = serde_json::from_str(&raw[lb..=rb])
        {
            let kept: Vec<String> = items
                .into_iter()
                .filter(|v| v.get("name").and_then(|n| n.as_str()) != Some(plugin_name))
                .filter_map(|v| serde_json::to_string(&v).ok())
                .collect();
            let replacement = if kept.is_empty() {
                "[\n]".to_string()
            } else {
                format!("[\n{}\n]", kept.join(",\n"))
            };
            return Some(format!("{}{}{}", &raw[..lb], replacement, &raw[rb + 1..]));
        }
    }
    let cleaned: Vec<&str> = raw.lines().filter(|l| !l.contains(&needle)).collect();
    Some(cleaned.join("\n"))
}

pub struct FontFixer;

/// Save the original of a file Kotodama is about to overwrite. The backup uses the
/// same `backup/files/...` layout as BackupManager, so a normal project restore
/// returns the exact original even for plugins.js, override.cfg and gamefont.css.
fn backup_original(project_dir: Option<&Path>, game_path: &Path, target: &Path) {
    let Some(project_dir) = project_dir else { return };
    let Ok(rel) = target.strip_prefix(game_path) else { return };
    let rel = rel.to_string_lossy().replace('\\', "/");
    let dst = project_dir.join("backup").join("files").join(&rel);
    if dst.exists() || !target.is_file() {
        return;
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(target, &dst);
    // Register in the manifest when one exists. The pipeline appends FontFixer
    // outputs to the manifest after calling fix(), but standalone callers still
    // benefit from this best-effort registration.
    let mp = project_dir.join("backup").join("manifest.json");
    if let Ok(raw) = fs::read_to_string(&mp)
        && let Ok(mut manifest) = serde_json::from_str::<crate::backup::BackupManifest>(&raw)
    {
        if !manifest.modified_files.contains(&rel) {
            manifest.modified_files.push(rel);
            let _ = crate::backup::BackupManager::save_manifest(project_dir, &manifest);
        }
    }
}

/// Copy a new file only through a temporary sibling and rename, so a crash never
/// leaves a half-written file in the game directory.
fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("kotodama_tmp");
    fs::write(&tmp, data)?;
    if let Ok(file) = fs::File::open(&tmp) {
        let _ = file.sync_all();
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

impl FontFixer {
    pub fn fix(game_path: &Path, resources_dir: &Path) -> Result<Vec<String>> {
        Self::fix_with_project(game_path, resources_dir, None)
    }

    /// Same as `fix`, but records originals in the project's backup manifest when available.
    pub fn fix_with_project(
        game_path: &Path,
        resources_dir: &Path,
        project_dir: Option<&Path>,
    ) -> Result<Vec<String>> {
        if !game_path.is_dir() {
            bail!("Папка игры не найдена: {}", game_path.display());
        }
        let font_src = resources_dir.join("fonts").join("PT_Sans-Web-Regular.ttf");
        if !font_src.is_file() {
            bail!("Файл шрифта не найден: {}", font_src.display());
        }

        let mut applied = Vec::new();

        // 1. Unity (BepInEx)
        let has_unity_data = fs::read_dir(game_path)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with("_Data"));
        if game_path.join("BepInEx").is_dir() || has_unity_data {
            let dst_dir = game_path.join("BepInEx").join("Translation").join("ru").join("Fonts");
            fs::create_dir_all(&dst_dir)?;
            let font_dst = dst_dir.join("PT_Sans.ttf");
            backup_original(project_dir, game_path, &font_dst);
            fs::copy(&font_src, &font_dst)?;

            let ini_path = game_path.join("BepInEx").join("config").join("AutoTranslatorConfig.ini");
            if ini_path.is_file() {
                let txt = fs::read_to_string(&ini_path).unwrap_or_default();
                // XUnity's UGUI OverrideFont accepts an installed system font name
                // (or an asset bundle), not a bare .ttf file in Translation/Fonts.
                // "PT_Sans.ttf" produced "override font is not available" at startup.
                if txt.contains("OverrideFont=") && !txt.contains("OverrideFont=Segoe UI") {
                    backup_original(project_dir, game_path, &ini_path);
                    let updated: Vec<String> = txt
                        .lines()
                        .map(|l| {
                            if l.starts_with("OverrideFont=") {
                                "OverrideFont=Segoe UI".to_string()
                            } else {
                                l.to_string()
                            }
                        })
                        .collect();
                    write_atomic(&ini_path, updated.join("\n").as_bytes())?;
                }
            }
            applied.push("Unity / BepInEx (шрифт Segoe UI для UGUI)".into());
        }

        // 2. Ren'Py
        if game_path.join("game").is_dir() {
            let fonts_dir = game_path.join("game").join("fonts");
            fs::create_dir_all(&fonts_dir)?;
            let font_dst = fonts_dir.join("PT_Sans.ttf");
            backup_original(project_dir, game_path, &font_dst);
            fs::copy(&font_src, &font_dst)?;

            let rpy_code = "\
# Kotodama Cyrillic Font Override
init 999 python:
    _ko_pt = 'fonts/PT_Sans.ttf'
    _ko_old_fonts = set()
    for _ko_g in ('text_font', 'name_text_font', 'interface_text_font', 'button_text_font', 'choice_button_text_font', 'history_text_font', 'notify_text_font', 'system_font'):
        if hasattr(gui, _ko_g):
            _ko_cur = getattr(gui, _ko_g)
            if _ko_cur and hasattr(_ko_cur, 'lower') and _ko_cur != _ko_pt and 'dejavu' not in _ko_cur.lower():
                _ko_old_fonts.add(_ko_cur)
            setattr(gui, _ko_g, _ko_pt)
    if hasattr(style, 'default'):
        style.default.font = _ko_pt
    for _ko_st in ('say_dialogue', 'say_label', 'choice_button_text', 'button_text', 'label_text', 'text', 'notify_text', 'quick_button_text', 'navigation_button_text', 'history_text', 'help_text', 'input'):
        if hasattr(style, _ko_st):
            try:
                _ko_s = getattr(style, _ko_st)
                if getattr(_ko_s, 'font', None) and hasattr(_ko_s.font, 'lower') and _ko_s.font != _ko_pt and 'dejavu' not in _ko_s.font.lower():
                    _ko_old_fonts.add(_ko_s.font)
                _ko_s.font = _ko_pt
            except Exception:
                pass
    for _ko_fn in _ko_old_fonts:
        for _ko_b in (False, True):
            for _ko_i in (False, True):
                config.font_replacement_map[(_ko_fn, _ko_b, _ko_i)] = (_ko_pt, _ko_b, _ko_i)
    if hasattr(gui, 'text_size') and isinstance(gui.text_size, (int, float)) and gui.text_size > 40:
        _ko_scale = 34.0 / float(gui.text_size)
        gui.text_size = int(round(gui.text_size * _ko_scale))
        if hasattr(gui, 'name_text_size') and isinstance(gui.name_text_size, (int, float)):
            gui.name_text_size = min(46, int(round(gui.name_text_size * _ko_scale)))
        if hasattr(gui, 'interface_text_size') and isinstance(gui.interface_text_size, (int, float)):
            gui.interface_text_size = min(38, int(round(gui.interface_text_size * _ko_scale)))
";
            backup_original(project_dir, game_path, &game_path.join("game").join("zz_kotodama_font.rpy"));
            write_atomic(&game_path.join("game").join("zz_kotodama_font.rpy"), rpy_code.as_bytes())?;
            // Clean up legacy path in tl/russian if present from older runs
            let legacy = game_path.join("game").join("tl").join("russian").join("font_override.rpy");
            if legacy.is_file() {
                let _ = fs::remove_file(&legacy);
            }
            applied.push("Ren'Py (game/zz_kotodama_font.rpy + fonts/PT_Sans.ttf)".into());
        }

        // 3. RPG Maker MV / MZ
        for fonts_sub in [game_path.join("fonts"), game_path.join("www").join("fonts")] {
            if fonts_sub.is_dir() {
                backup_original(project_dir, game_path, &fonts_sub.join("PT_Sans.ttf"));
                fs::copy(&font_src, fonts_sub.join("PT_Sans.ttf"))?;
                let css_file = fonts_sub.join("gamefont.css");
                if css_file.is_file() {
                    let bak_css = fonts_sub.join("gamefont.css.bak");
                    if !bak_css.exists() {
                        fs::copy(&css_file, &bak_css)?;
                    }
                    backup_original(project_dir, game_path, &css_file);
                    let css_txt = "\
@font-face {
    font-family: GameFont;
    src: url('PT_Sans.ttf');
}
body, * {
    font-family: GameFont, 'PT Sans', sans-serif !important;
}
";
                    write_atomic(&css_file, css_txt.as_bytes())?;
                }
                applied.push("RPG Maker (gamefont.css -> PT_Sans.ttf)".into());
            }
        }

        // 3.5 RPG Maker Text Auto-Fit Guard (messages, help, choices)
        for js_sub in [
            game_path.join("js").join("plugins"),
            game_path.join("www").join("js").join("plugins"),
        ] {
            if js_sub.is_dir() {
                let choice_code = r##"// Kotodama Text Auto-Fit (RPG Maker MV / MZ)
// Made by Kotodama. Wraps long Russian words and shrinks font only when needed.
// Every hook is guarded: on any error the original engine behavior is preserved.
(function () {
    'use strict';

    var MZ = typeof Utils !== 'undefined' && Utils.RPGMAKER_NAME === 'MZ';
    var MIN_SCALE = 0.62;
    var ESC = /\x1b(?:[A-Z]+(?:\[[^\]]*\]|<[^>]*>)?|[\$\.\|\^!><\{\}\\]|.)/gi;

    function stripEscapes(text) {
        return String(text == null ? '' : text).replace(ESC, '').replace(/\f/g, '\n');
    }

    function wrapLimit(win) {
        try {
            if (win && win.contents) return win.contents.width;
        } catch (e) {}
        return 0;
    }

    function previousVisibleChar(text, i) {
        var before = text.slice(Math.max(0, i - 64), i).replace(ESC, '');
        return before.length ? before.charAt(before.length - 1) : '\n';
    }

    function isWordStart(text, i) {
        var c = text.charAt(i);
        if (!c || c === ' ' || c === '\n' || c === '\f' || c === '\x1b' || c.charCodeAt(0) < 0x20) return false;
        var p = previousVisibleChar(text, i);
        return p === ' ' || p === '\n' || p === '\f';
    }

    function wordAt(text, i) {
        var m = /^[^\s\x1b]+/.exec(text.slice(i));
        return m ? m[0] : '';
    }

    // Convert newlines/page breaks back to a plain list of paragraphs for fitting.
    function paragraphs(text) {
        return stripEscapes(text).split('\n');
    }

    function countLinesAt(win, text, size, width) {
        if (!win || !win.contents || typeof win.textWidth !== 'function') return 1;
        var saved = win.contents.fontSize;
        win.contents.fontSize = size;
        var lines = 0;
        var parts = paragraphs(text);
        for (var p = 0; p < parts.length; p++) {
            var para = parts[p];
            if (para.length === 0) { lines++; continue; }
            var words = para.split(' ');
            var x = 0;
            lines++;
            for (var i = 0; i < words.length; i++) {
                var w = words[i];
                if (!w) continue;
                var ww = win.textWidth(w);
                var sw = x > 0 ? win.textWidth(' ') : 0;
                if (x > 0 && x + sw + ww > width) {
                    lines++;
                    x = ww;
                } else {
                    x += sw + ww;
                }
            }
        }
        win.contents.fontSize = saved;
        return Math.max(1, lines);
    }

    function fitFontSize(win, text, width, height, base) {
        if (!text || !win || !win.contents || width <= 0 || height <= 0) return base;
        var min = Math.max(10, Math.floor(base * MIN_SCALE));
        function fits(size) {
            var old = win.contents.fontSize;
            win.contents.fontSize = size;
            var lh = (typeof win.lineHeight === 'function') ? win.lineHeight() : (size + 8);
            win.contents.fontSize = old;
            return countLinesAt(win, text, size, width) * lh <= height + 2;
        }
        if (fits(base)) return base;
        // Only shrink when a readable size actually makes the whole remaining text
        // fit. If the text is longer than a full page even at min size, keep the
        // normal font and let RPG Maker paginate it naturally.
        for (var size = base - 1; size >= min; size--) {
            if (fits(size)) return size;
        }
        return base;
    }

    // ---------- word wrapping ----------

    var alreadyWrapped = false;
    try {
        alreadyWrapped = !!(typeof Window_Message !== 'undefined' && Window_Message.prototype._rusWrap);
    } catch (e) {}

    if (!alreadyWrapped && typeof Window_Base !== 'undefined') {
        if (!MZ && Window_Base.prototype.processNormalCharacter) {
            var _processNormalCharacter = Window_Base.prototype.processNormalCharacter;
            Window_Base.prototype.processNormalCharacter = function (textState) {
                try {
                    if (this._kotoWrap && textState && typeof textState.text === 'string') {
                        var i = textState.index, t = textState.text, c = t.charAt(i);
                        var lim = wrapLimit(this);
                        if (c && lim > 0 && textState.x > textState.left) {
                            var shouldBreak = false;
                            if (isWordStart(t, i)) {
                                var w = this.textWidth(stripEscapes(wordAt(t, i)));
                                shouldBreak = textState.x + w > lim;
                            } else if (textState.x + this.textWidth(stripEscapes(c)) > lim) {
                                shouldBreak = true;
                            }
                            if (shouldBreak) {
                                textState.text = t.slice(0, i) + '\n' + t.slice(i);
                                return;
                            }
                        }
                    }
                } catch (e) {}
                return _processNormalCharacter.call(this, textState);
            };
        } else if (MZ && Window_Base.prototype.processCharacter) {
            var _processCharacter = Window_Base.prototype.processCharacter;
            Window_Base.prototype.processCharacter = function (textState) {
                try {
                    if (this._kotoWrap && textState && !textState.rtl && typeof textState.text === 'string') {
                        var i = textState.index, t = textState.text, c = t.charAt(i);
                        var lim = wrapLimit(this);
                        if (c && lim > 0 && textState.x > textState.startX) {
                            var tail = t.slice(i);
                            var w = this.textWidth(stripEscapes(wordAt(t, i)));
                            var tooWide = isWordStart(t, i) ? (textState.x + w > lim) : (textState.x + this.textWidth(stripEscapes(c)) > lim);
                            if (tooWide) {
                                if (typeof this.flushTextState === 'function') this.flushTextState(textState);
                                textState.text = t.slice(0, i) + '\n' + t.slice(i);
                                return;
                            }
                        }
                    }
                } catch (e) {}
                return _processCharacter.call(this, textState);
            };
        }

        [typeof Window_Message !== 'undefined' ? Window_Message : null,
         typeof Window_ScrollText !== 'undefined' ? Window_ScrollText : null,
         typeof Window_Help !== 'undefined' ? Window_Help : null].forEach(function (cls) {
            if (cls) cls.prototype._kotoWrap = true;
        });
    }

    // ---------- font fitting ----------

    if (typeof Window_Base !== 'undefined') {
        var _resetFontSettings = Window_Base.prototype.resetFontSettings;
        Window_Base.prototype.resetFontSettings = function () {
            _resetFontSettings.call(this);
            try {
                if (this._kotoFontSize && this.contents) this.contents.fontSize = this._kotoFontSize;
                else if (this._kotoHelpFontSize && this.contents) this.contents.fontSize = this._kotoHelpFontSize;
            } catch (e) {}
        };
    }

    if (typeof Window_Message !== 'undefined' && Window_Message.prototype.newPage) {
        var _messageNewPage = Window_Message.prototype.newPage;
        Window_Message.prototype.newPage = function (textState) {
            try {
                if (textState && typeof textState.text === 'string' && this.contents) {
                    var base = (typeof this.standardFontSize === 'function') ? this.standardFontSize() : this.contents.fontSize;
                    if (!base || base < 8) base = this.contents.fontSize || 28;
                    var left = (typeof this.newLineX === 'function') ? this.newLineX() : 0;
                    var width = Math.max(1, this.contents.width - left);
                    var rest = textState.text.slice(textState.index || 0);
                    var size = fitFontSize(this, rest, width, this.contents.height, base);
                    this._kotoFontSize = size < base ? size : 0;
                }
            } catch (e) { this._kotoFontSize = 0; }
            return _messageNewPage.call(this, textState);
        };
        if (Window_Message.prototype.terminateMessage) {
            var _terminateMessage = Window_Message.prototype.terminateMessage;
            Window_Message.prototype.terminateMessage = function () {
                this._kotoFontSize = 0;
                return _terminateMessage.apply(this, arguments);
            };
        }
    }

    if (typeof Window_Help !== 'undefined' && Window_Help.prototype.refresh) {
        var _helpRefresh = Window_Help.prototype.refresh;
        Window_Help.prototype.refresh = function () {
            try {
                this._kotoHelpFontSize = 0;
                if (this.contents && this._text) {
                    var base = (typeof this.standardFontSize === 'function') ? this.standardFontSize() : (this.contents.fontSize || 28);
                    var size = fitFontSize(this, String(this._text), this.contents.width, this.contents.height, base);
                    if (size < base) this._kotoHelpFontSize = size;
                }
            } catch (e) { this._kotoHelpFontSize = 0; }
            return _helpRefresh.call(this);
        };
    }

    // ---------- choices ----------

    if (typeof Window_ChoiceList !== 'undefined' && Window_ChoiceList.prototype.drawItem) {
        var _drawChoiceItem = Window_ChoiceList.prototype.drawItem;
        Window_ChoiceList.prototype.drawItem = function (index) {
            var rect = this.itemRectForText ? this.itemRectForText(index) : this.itemRect(index);
            var text = this.commandName ? this.commandName(index) : (this._list && this._list[index] ? this._list[index].name : '');
            if (text && this.textWidth && this.contents) {
                var tw = this.textWidth(text);
                var maxW = rect.width - 12;
                if (tw > maxW && maxW > 0) {
                    var scale = Math.max(0.6, Math.min(1.0, maxW / tw));
                    var origSize = this.contents.fontSize;
                    var stdSize = (typeof this.standardFontSize === 'function') ? this.standardFontSize() : origSize;
                    this.contents.fontSize = Math.floor(stdSize * scale);
                    _drawChoiceItem.call(this, index);
                    this.contents.fontSize = origSize;
                    return;
                }
            }
            return _drawChoiceItem.call(this, index);
        };
    }
})();"##;
                backup_original(project_dir, game_path, &js_sub.join("KotodamaChoices.js"));
                write_atomic(&js_sub.join("KotodamaChoices.js"), choice_code.as_bytes())?;
                if let Some(js_root) = js_sub.parent() {
                    let pjs = js_root.join("plugins.js");
                    if pjs.is_file() {
                        let mut p_txt = fs::read_to_string(&pjs).unwrap_or_default();
                        let mut pjs_changed = false;
                        // Strip orphaned legacy Russificator entry if Russificator.js no longer exists
                        if !js_sub.join("Russificator.js").is_file()
                            && let Some(cleaned) = remove_plugin_entry(&p_txt, "Russificator")
                        {
                            p_txt = cleaned;
                            pjs_changed = true;
                        }
                        let plug_entry = r#"{"name":"KotodamaChoices","status":true,"description":"Kotodama Text Auto-Fit: wrapping and font fitting for Russian text","parameters":{}}"#;
                        // Keep the auto-fit plugin last so its hooks wrap every other
                        // message/choice/help plugin instead of being wrapped by them.
                        if let Some(moved) = remove_plugin_entry(&p_txt, "KotodamaChoices") {
                            p_txt = moved;
                            pjs_changed = true;
                        }
                        if let Some(added) = add_plugin_entry(&p_txt, "KotodamaChoices", plug_entry) {
                            p_txt = added;
                            pjs_changed = true;
                        }
                        if pjs_changed {
                            backup_original(project_dir, game_path, &pjs);
                            write_atomic(&pjs, p_txt.as_bytes())?;
                        }
                    }
                }
                applied.push("RPG Maker Text Auto-Fit (KotodamaChoices.js)".into());
            }
        }

        // 4. Godot Engine override
        let has_godot_pck = fs::read_dir(game_path)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.ends_with(".pck") || n.ends_with(".pck.bak")
            });
        if has_godot_pck || game_path.join("project.godot").is_file() || game_path.join("project.binary").is_file() {
            let override_cfg = game_path.join("override.cfg");
            let mut cfg_txt = if override_cfg.is_file() {
                let raw = fs::read_to_string(&override_cfg).unwrap_or_default();
                let is_pure_koto = raw.trim() == "[internationalization]\nlocale/locale=\"ru\"";
                let bak = game_path.join("override.cfg.kotodama_bak");
                if !is_pure_koto && !bak.exists() {
                    let _ = fs::copy(&override_cfg, &bak);
                }
                raw
            } else {
                String::new()
            };
            if !cfg_txt.contains("PT_Sans.ttf") {
                let root_font = game_path.join("PT_Sans.ttf");
                backup_original(project_dir, game_path, &root_font);
                fs::copy(&font_src, &root_font)?;
                if !cfg_txt.is_empty() && !cfg_txt.ends_with('\n') {
                    cfg_txt.push('\n');
                }
                if !cfg_txt.contains("[gui]") {
                    cfg_txt.push_str("[gui]\n");
                }
                cfg_txt.push_str("theme/custom_font=\"res://PT_Sans.ttf\"\n");
                backup_original(project_dir, game_path, &override_cfg);
                write_atomic(&override_cfg, cfg_txt.as_bytes())?;
                applied.push("Godot Engine (override.cfg -> PT_Sans.ttf)".into());
            }
        }

        if applied.is_empty() {
            let root_font = game_path.join("PT_Sans.ttf");
            backup_original(project_dir, game_path, &root_font);
            fs::copy(&font_src, &root_font)?;
            applied.push("Общий инжектор: PT_Sans.ttf скопирован в корень игры".into());
        }

        Ok(applied)
    }

    pub fn restore(game_path: &Path) -> Result<Vec<String>> {
        let mut restored = Vec::new();
        for fonts_sub in [game_path.join("fonts"), game_path.join("www").join("fonts")] {
            let bak = fonts_sub.join("gamefont.css.bak");
            if bak.is_file() {
                fs::copy(&bak, fonts_sub.join("gamefont.css"))?;
                let _ = fs::remove_file(&bak);
                restored.push("Восстановлен RPG Maker gamefont.css".into());
            }
            let pt = fonts_sub.join("PT_Sans.ttf");
            if pt.is_file() {
                let _ = fs::remove_file(pt);
            }
        }

        for f in [
            game_path.join("game").join("zz_kotodama_font.rpy"),
            game_path.join("game").join("zz_kotodama_font.rpyc"),
            game_path.join("game").join("tl").join("russian").join("font_override.rpy"),
            game_path.join("game").join("tl").join("russian").join("font_override.rpyc"),
            game_path.join("game").join("fonts").join("PT_Sans.ttf"),
        ] {
            if f.is_file() {
                let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
                let _ = fs::remove_file(&f);
                restored.push(format!("Удалён Ren'Py {name}"));
            }
        }

        for js_sub in [
            game_path.join("js").join("plugins"),
            game_path.join("www").join("js").join("plugins"),
        ] {
            let cp = js_sub.join("KotodamaChoices.js");
            if cp.is_file() {
                let _ = fs::remove_file(cp);
                restored.push("Удалён RPG Maker KotodamaChoices.js".into());
            }
            if let Some(js_root) = js_sub.parent() {
                let pjs = js_root.join("plugins.js");
                if pjs.is_file()
                    && let Ok(raw) = fs::read_to_string(&pjs)
                    && let Some(cleaned) = remove_plugin_entry(&raw, "KotodamaChoices")
                {
                    let _ = fs::write(&pjs, cleaned);
                    restored.push("Удалена запись KotodamaChoices из plugins.js".into());
                }
            }
        }

        let ini_bak = game_path.join("BepInEx").join("config").join("AutoTranslatorConfig.ini.kotodama_bak");
        let ini_cfg = game_path.join("BepInEx").join("config").join("AutoTranslatorConfig.ini");
        if ini_bak.is_file() {
            let _ = fs::rename(&ini_bak, &ini_cfg);
            restored.push("Восстановлен AutoTranslatorConfig.ini".into());
        }

        let bak_cfg = game_path.join("override.cfg.kotodama_bak");
        let override_cfg = game_path.join("override.cfg");
        if bak_cfg.is_file() {
            fs::rename(&bak_cfg, &override_cfg)?;
            restored.push("Восстановлен Godot override.cfg из бэкапа".into());
        } else if override_cfg.is_file() {
            let txt = fs::read_to_string(&override_cfg).unwrap_or_default();
            if txt.contains("PT_Sans.ttf") {
                let cleaned: Vec<_> = txt
                    .lines()
                    .filter(|l| !l.contains("PT_Sans.ttf"))
                    .collect();
                if cleaned.is_empty() {
                    let _ = fs::remove_file(&override_cfg);
                } else {
                    fs::write(&override_cfg, format!("{}\n", cleaned.join("\n")))?;
                }
                restored.push("Очищен Godot override.cfg от PT_Sans.ttf".into());
            }
        }

        for extra in [
            game_path.join("PT_Sans.ttf"),
            game_path.join("BepInEx").join("Translation").join("ru").join("Fonts").join("PT_Sans.ttf"),
        ] {
            if extra.is_file() {
                let _ = fs::remove_file(&extra);
            }
        }

        Ok(restored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpgmaker_plugins_js_fixes_multiline_and_removes_orphan_russificator() {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("kotodama_fonts_test_{uniq}"));
        let res_dir = root.join("res");
        let font_dir = res_dir.join("fonts");
        let game_dir = root.join("game");
        let js_dir = game_dir.join("www").join("js");
        let plugins_dir = js_dir.join("plugins");
        let fonts_dir = game_dir.join("www").join("fonts");
        fs::create_dir_all(&font_dir).unwrap();
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&fonts_dir).unwrap();
        fs::write(font_dir.join("PT_Sans-Web-Regular.ttf"), b"font").unwrap();
        fs::write(plugins_dir.join("Core.js"), b"// core").unwrap();

        let initial_plugins = concat!(
            "// Generated by RPG Maker.\n",
            "var $plugins =\n",
            "[\n",
            "{\"name\":\"Core\",\"status\":true,\"description\":\"\",\"parameters\":{}},\n",
            "{\"name\":\"Russificator\",\"status\":true,\"description\":\"legacy\",\"parameters\":{}}\n",
            "];\n",
        );
        let pjs = js_dir.join("plugins.js");
        fs::write(&pjs, initial_plugins).unwrap();

        FontFixer::fix(&game_dir, &res_dir).unwrap();
        let after_fix = fs::read_to_string(&pjs).unwrap();
        assert!(!after_fix.contains("\"name\":\"Russificator\""), "orphan Russificator must be removed: {after_fix}");
        assert!(after_fix.contains("\"name\":\"KotodamaChoices\""), "KotodamaChoices must be registered: {after_fix}");
        let plugin_js = fs::read_to_string(plugins_dir.join("KotodamaChoices.js")).unwrap();
        assert!(plugin_js.contains("fitFontSize"), "message auto-fit code must be generated");
        assert!(plugin_js.contains("Window_Message.prototype.newPage"), "message window must be hooked");
        assert!(plugin_js.contains("_kotoWrap"), "word wrapping must be generated");
        let lb = after_fix.find('[').unwrap();
        let rb = after_fix.rfind(']').unwrap();
        let arr: serde_json::Value = serde_json::from_str(&after_fix[lb..=rb]).unwrap();
        let arr_plugins = arr.as_array().unwrap();
        assert_eq!(arr_plugins.len(), 2);
        assert_eq!(arr_plugins.last().unwrap()["name"], "KotodamaChoices");

        FontFixer::restore(&game_dir).unwrap();
        let after_restore = fs::read_to_string(&pjs).unwrap();
        assert!(!after_restore.contains("\"name\":\"KotodamaChoices\""));
        let lb2 = after_restore.find('[').unwrap();
        let rb2 = after_restore.rfind(']').unwrap();
        let arr2: serde_json::Value = serde_json::from_str(&after_restore[lb2..=rb2]).unwrap();
        assert_eq!(arr2.as_array().unwrap().len(), 1);

        let _ = fs::remove_dir_all(&root);
    }
}
