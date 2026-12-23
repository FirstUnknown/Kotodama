use std::fs;
use std::path::Path;

use anyhow::{bail, Result};

use crate::backup::{BackupManager, BackupManifest};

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

/// Result of applying font fixes. `modified_files` were snapshotted before being
/// overwritten; `added_files` did not exist beforehand and are registered for
/// removal on restore.
#[derive(Debug, Clone, Default)]
pub struct FontFixOutcome {
    pub applied: Vec<String>,
    pub modified_files: Vec<String>,
    pub added_files: Vec<String>,
}

fn relative_game_path(game_path: &Path, target: &Path) -> Result<String> {
    let rel = target
        .strip_prefix(game_path)
        .map_err(|_| anyhow::anyhow!("Цель вне папки игры: {}", target.display()))?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    if rel.is_empty()
        || Path::new(&rel)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("Некорректный путь файла шрифта: {}", target.display());
    }
    Ok(rel)
}

/// Journal a font file before Kotodama writes it. Existing files are snapshotted
/// (and the manifest saved) before the write; new files are recorded as created
/// so restore removes only proven Kotodama-created paths.
fn prepare_font_target(
    project_dir: Option<&Path>,
    game_path: &Path,
    target: &Path,
    modified: &mut Vec<String>,
    added: &mut Vec<String>,
) -> Result<()> {
    let Some(project_dir) = project_dir else {
        return Ok(());
    };
    let rel = relative_game_path(game_path, target)?;
    if target.exists() && !target.is_file() {
        bail!("Цель шрифта занята каталогом: {}", target.display());
    }
    if target.is_file() {
        // A path recorded as added and without a snapshot is a file Kotodama
        // created on a previous run. It is still Kotodama-owned (not modified):
        // keeping it in added avoids a false "manifest incomplete" warning and
        // lets restore delete it. A legacy added+snapshot entry is promoted by
        // snapshot_file to modified so the user's original is preserved.
        let manifest = BackupManager::try_load_manifest(project_dir, game_path)?;
        let snapshot = BackupManager::backup_root(project_dir).join("files").join(&rel);
        if manifest.added_files.contains(&rel) && !snapshot.is_file() {
            if !added.contains(&rel) {
                added.push(rel);
            }
            return Ok(());
        }
        BackupManager::snapshot_file(project_dir, game_path, &rel)?;
        if !modified.contains(&rel) {
            modified.push(rel);
        }
    } else {
        BackupManager::record_added_file(project_dir, game_path, &rel)?;
        if !added.contains(&rel) {
            added.push(rel);
        }
    }
    Ok(())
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
        Self::fix_with_project(game_path, resources_dir, None).map(|o| o.applied)
    }

    /// Same as `fix`, but records originals in the project's backup manifest when available.
    pub fn fix_with_project(
        game_path: &Path,
        resources_dir: &Path,
        project_dir: Option<&Path>,
    ) -> Result<FontFixOutcome> {
        if !game_path.is_dir() {
            bail!("Папка игры не найдена: {}", game_path.display());
        }
        let font_src = resources_dir.join("fonts").join("PT_Sans-Web-Regular.ttf");
        if !font_src.is_file() {
            bail!("Файл шрифта не найден: {}", font_src.display());
        }

        let mut applied = Vec::new();
        let mut modified_files = Vec::new();
        let mut added_files = Vec::new();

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
            prepare_font_target(
                project_dir,
                game_path,
                &font_dst,
                &mut modified_files,
                &mut added_files,
            )?;
            fs::copy(&font_src, &font_dst)?;

            let ini_path = game_path.join("BepInEx").join("config").join("AutoTranslatorConfig.ini");
            if ini_path.is_file() {
                let txt = fs::read_to_string(&ini_path).unwrap_or_default();
                // XUnity's UGUI OverrideFont accepts an installed system font name
                // (or an asset bundle), not a bare .ttf file in Translation/Fonts.
                // "PT_Sans.ttf" produced "override font is not available" at startup.
                if txt.contains("OverrideFont=") && !txt.contains("OverrideFont=Segoe UI") {
                    prepare_font_target(
                        project_dir,
                        game_path,
                        &ini_path,
                        &mut modified_files,
                        &mut added_files,
                    )?;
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
            prepare_font_target(
                project_dir,
                game_path,
                &font_dst,
                &mut modified_files,
                &mut added_files,
            )?;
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
            prepare_font_target(
                project_dir,
                game_path,
                &game_path.join("game").join("zz_kotodama_font.rpy"),
                &mut modified_files,
                &mut added_files,
            )?;
            write_atomic(&game_path.join("game").join("zz_kotodama_font.rpy"), rpy_code.as_bytes())?;
            // Clean up legacy path in tl/russian if present from older runs
            let legacy = game_path.join("game").join("tl").join("russian").join("font_override.rpy");
            if legacy.is_file() {
                // Make the legacy cleanup recoverable too: snapshot and register
                // it before removing, so restore brings the old file back.
                prepare_font_target(
                    project_dir,
                    game_path,
                    &legacy,
                    &mut modified_files,
                    &mut added_files,
                )?;
                fs::remove_file(&legacy)?;
                let legacy_rpyc = legacy.with_extension("rpyc");
                if legacy_rpyc.is_file() {
                    prepare_font_target(
                        project_dir,
                        game_path,
                        &legacy_rpyc,
                        &mut modified_files,
                        &mut added_files,
                    )?;
                    fs::remove_file(&legacy_rpyc)?;
                }
            }
            applied.push("Ren'Py (game/zz_kotodama_font.rpy + fonts/PT_Sans.ttf)".into());
        }

        // 3. RPG Maker MV / MZ
        for fonts_sub in [game_path.join("fonts"), game_path.join("www").join("fonts")] {
            if fonts_sub.is_dir() {
                prepare_font_target(
                    project_dir,
                    game_path,
                    &fonts_sub.join("PT_Sans.ttf"),
                    &mut modified_files,
                    &mut added_files,
                )?;
                fs::copy(&font_src, fonts_sub.join("PT_Sans.ttf"))?;
                let css_file = fonts_sub.join("gamefont.css");
                if css_file.is_file() {
                    let bak_css = fonts_sub.join("gamefont.css.bak");
                    if !bak_css.exists() {
                        fs::copy(&css_file, &bak_css)?;
                    }
                    prepare_font_target(
                        project_dir,
                        game_path,
                        &css_file,
                        &mut modified_files,
                        &mut added_files,
                    )?;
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
                prepare_font_target(
                    project_dir,
                    game_path,
                    &js_sub.join("KotodamaChoices.js"),
                    &mut modified_files,
                    &mut added_files,
                )?;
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
                            prepare_font_target(
                                project_dir,
                                game_path,
                                &pjs,
                                &mut modified_files,
                                &mut added_files,
                            )?;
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
                    fs::copy(&override_cfg, &bak)?;
                }
                raw
            } else {
                String::new()
            };
            if !cfg_txt.contains("PT_Sans.ttf") {
                let root_font = game_path.join("PT_Sans.ttf");
                prepare_font_target(
                    project_dir,
                    game_path,
                    &root_font,
                    &mut modified_files,
                    &mut added_files,
                )?;
                fs::copy(&font_src, &root_font)?;
                if !cfg_txt.is_empty() && !cfg_txt.ends_with('\n') {
                    cfg_txt.push('\n');
                }
                if !cfg_txt.contains("[gui]") {
                    cfg_txt.push_str("[gui]\n");
                }
                cfg_txt.push_str("theme/custom_font=\"res://PT_Sans.ttf\"\n");
                prepare_font_target(
                    project_dir,
                    game_path,
                    &override_cfg,
                    &mut modified_files,
                    &mut added_files,
                )?;
                write_atomic(&override_cfg, cfg_txt.as_bytes())?;
                applied.push("Godot Engine (override.cfg -> PT_Sans.ttf)".into());
            }
        }

        if applied.is_empty() {
            let root_font = game_path.join("PT_Sans.ttf");
            prepare_font_target(
                project_dir,
                game_path,
                &root_font,
                &mut modified_files,
                &mut added_files,
            )?;
            fs::copy(&font_src, &root_font)?;
            applied.push("Общий инжектор: PT_Sans.ttf скопирован в корень игры".into());
        }

        Ok(FontFixOutcome {
            applied,
            modified_files,
            added_files,
        })
    }

    /// Conservative font cleanup without project context. Only files whose content
    /// proves they were generated by Kotodama are removed; nothing else is deleted.
    /// Prefer `restore_with_project` when a project is available: it also removes
    /// files that the backup manifest proves Kotodama created.
    pub fn restore(game_path: &Path) -> Result<Vec<String>> {
        Self::restore_with_manifest(game_path, None)
    }

    /// Restore font hooks using the project's backup manifest. Modified files are
    /// left for `BackupManager::restore_game` (which restores their snapshot);
    /// only files recorded as newly created (and not also snapshotted) are deleted.
    pub fn restore_with_project(game_path: &Path, project_dir: &Path) -> Result<Vec<String>> {
        let manifest = BackupManager::try_load_manifest(project_dir, game_path)?;
        Self::restore_with_manifest(game_path, Some(&manifest))
    }

    fn restore_with_manifest(
        game_path: &Path,
        manifest: Option<&BackupManifest>,
    ) -> Result<Vec<String>> {
        fn rel_for(game_path: &Path, path: &Path) -> Option<String> {
            path.strip_prefix(game_path)
                .ok()
                .map(|r| r.to_string_lossy().replace('\\', "/"))
        }
        // A manifest entry wins over content heuristics: modified (snapshotted)
        // files are restored by BackupManager and must never be deleted here.
        let may_remove = |path: &Path, marker: Option<&str>| -> bool {
            if let Some(manifest) = manifest
                && let Some(rel) = rel_for(game_path, path)
            {
                if manifest.modified_files.iter().any(|r| r == &rel) {
                    return false;
                }
                if manifest.added_files.iter().any(|r| r == &rel) {
                    return true;
                }
            }
            match marker {
                Some(marker) => fs::read_to_string(path)
                    .map(|s| s.contains(marker))
                    .unwrap_or(false),
                None => false,
            }
        };

        let mut restored = Vec::new();
        for fonts_sub in [game_path.join("fonts"), game_path.join("www").join("fonts")] {
            let bak = fonts_sub.join("gamefont.css.bak");
            if bak.is_file() {
                fs::copy(&bak, fonts_sub.join("gamefont.css"))?;
                let _ = fs::remove_file(&bak);
                restored.push("Восстановлен RPG Maker gamefont.css".into());
            }
            let pt = fonts_sub.join("PT_Sans.ttf");
            if pt.is_file() && may_remove(&pt, None) {
                let _ = fs::remove_file(pt);
                restored.push("Удалён RPG Maker fonts/PT_Sans.ttf".into());
            }
        }

        let is_modified = |path: &Path| -> bool {
            manifest
                .and_then(|m| {
                    rel_for(game_path, path)
                        .map(|rel| m.modified_files.iter().any(|r| r == &rel))
                })
                .unwrap_or(false)
        };

        // A compiled .rpyc has no readable text marker, but when its .rpy is
        // proven Kotodama-owned (manifest added or generated content) the pair
        // belongs to the hook and both should be removed. Modified files remain
        // protected by the manifest and are restored from snapshots instead.
        for (rpy, rpyc, marker) in [
            (
                game_path.join("game").join("zz_kotodama_font.rpy"),
                game_path.join("game").join("zz_kotodama_font.rpyc"),
                Some("Kotodama Cyrillic Font Override"),
            ),
            (
                game_path.join("game").join("tl").join("russian").join("font_override.rpy"),
                game_path.join("game").join("tl").join("russian").join("font_override.rpyc"),
                Some("Kotodama"),
            ),
        ] {
            let pair_owned = (rpy.is_file() && may_remove(&rpy, marker))
                || (rpyc.is_file() && may_remove(&rpyc, None));
            if pair_owned {
                for f in [&rpy, &rpyc] {
                    if f.is_file() && !is_modified(f) {
                        let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let _ = fs::remove_file(f);
                        restored.push(format!("Удалён Ren'Py {name}"));
                    }
                }
            }
        }
        let renpy_font = game_path.join("game").join("fonts").join("PT_Sans.ttf");
        if renpy_font.is_file() && may_remove(&renpy_font, None) {
            let _ = fs::remove_file(&renpy_font);
            restored.push("Удалён Ren'Py PT_Sans.ttf".into());
        }

        for js_sub in [
            game_path.join("js").join("plugins"),
            game_path.join("www").join("js").join("plugins"),
        ] {
            let cp = js_sub.join("KotodamaChoices.js");
            if cp.is_file() && may_remove(&cp, Some("Kotodama Text Auto-Fit")) {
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
                    if may_remove(&override_cfg, Some("PT_Sans.ttf")) {
                        let _ = fs::remove_file(&override_cfg);
                    }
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
            if extra.is_file() && may_remove(&extra, None) {
                let _ = fs::remove_file(&extra);
                restored.push("Удалён Kotodama PT_Sans.ttf".into());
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

    fn font_fixture(label: &str) -> std::path::PathBuf {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("kotodama_fonts_{label}_{uniq}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("res").join("fonts")).unwrap();
        fs::write(root.join("res").join("fonts").join("PT_Sans-Web-Regular.ttf"), b"new font").unwrap();
        fs::create_dir_all(root.join("game").join("www").join("fonts")).unwrap();
        fs::create_dir_all(root.join("game").join("www").join("js").join("plugins")).unwrap();
        root
    }

    #[test]
    fn pre_existing_files_with_kotodama_names_are_restored_not_deleted() {
        let root = font_fixture("preexisting");
        let game = root.join("game");
        let proj = root.join("project");
        let fonts = game.join("www").join("fonts");
        let plugins = game.join("www").join("js").join("plugins");
        let choices = plugins.join("KotodamaChoices.js");
        let pt = fonts.join("PT_Sans.ttf");
        let pjs = game.join("www").join("js").join("plugins.js");
        fs::write(&choices, "// user-authored choices plugin").unwrap();
        fs::write(&pt, "user font").unwrap();
        fs::write(&pjs, "var $plugins = [{\"name\":\"Core\"}];").unwrap();

        let outcome =
            FontFixer::fix_with_project(&game, &root.join("res"), Some(&proj)).unwrap();
        assert!(
            outcome.modified_files.iter().any(|p| p == "www/js/plugins/KotodamaChoices.js"),
            "pre-existing plugin must be classified as modified: {:?}",
            outcome.modified_files
        );
        assert!(
            !outcome.added_files.iter().any(|p| p == "www/js/plugins/KotodamaChoices.js"),
            "pre-existing plugin must never be classified as added: {:?}",
            outcome.added_files
        );
        assert!(outcome.modified_files.iter().any(|p| p == "www/fonts/PT_Sans.ttf"));
        assert!(outcome.added_files.iter().any(|p| p == "www/fonts/gamefont.css") == false);

        // Same order as the app's restore: project-aware font cleanup (which must
        // not delete modified files), then the backup manager restores snapshots.
        FontFixer::restore_with_project(&game, &proj).unwrap();
        assert!(choices.is_file(), "modified files must not be deleted before snapshot restore");
        assert!(pt.is_file(), "modified files must not be deleted before snapshot restore");
        BackupManager::restore_game(&proj, &game).unwrap();
        assert_eq!(fs::read_to_string(&choices).unwrap(), "// user-authored choices plugin");
        assert_eq!(fs::read_to_string(&pt).unwrap(), "user font");
        assert!(!fs::read_to_string(&pjs).unwrap().contains("KotodamaChoices"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_without_manifest_does_not_delete_ambiguous_font_files() {
        let root = font_fixture("ambiguous");
        let game = root.join("game");
        let pt = game.join("www").join("fonts").join("PT_Sans.ttf");
        let choices = game.join("www").join("js").join("plugins").join("KotodamaChoices.js");
        fs::write(&pt, "user font").unwrap();
        fs::write(&choices, "// user choices").unwrap();

        FontFixer::restore(&game).unwrap();
        assert!(pt.is_file(), "PT_Sans.ttf without a manifest is not proven Kotodama-created");
        assert!(choices.is_file(), "a user file with a Kotodama name must not be deleted");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_fails_before_overwrite_when_backup_manifest_is_corrupt() {
        let root = font_fixture("corruptmanifest");
        let game = root.join("game");
        let proj = root.join("project");
        let pt = game.join("www").join("fonts").join("PT_Sans.ttf");
        fs::write(&pt, "user font").unwrap();
        fs::create_dir_all(proj.join("backup")).unwrap();
        fs::write(proj.join("backup").join("manifest.json"), "{not json").unwrap();

        let res = FontFixer::fix_with_project(&game, &root.join("res"), Some(&proj));
        assert!(res.is_err(), "a corrupt manifest must abort the fix before writing");
        assert_eq!(fs::read_to_string(&pt).unwrap(), "user font");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn repeat_font_fix_keeps_kotodama_created_files_classified_as_added() {
        let root = font_fixture("repeat_owned");
        let game = root.join("game");
        let res = root.join("res");
        let proj = root.join("project");

        let first = FontFixer::fix_with_project(&game, &res, Some(&proj)).unwrap();
        assert!(first.added_files.iter().any(|p| p == "www/fonts/PT_Sans.ttf"));
        assert!(first.added_files.iter().any(|p| p == "www/js/plugins/KotodamaChoices.js"));

        // Second run sees files Kotodama created itself. They must stay "added"
        // (no snapshot), not become "modified" and trigger a false manifest gap.
        let second = FontFixer::fix_with_project(&game, &res, Some(&proj)).unwrap();
        for rel in ["www/fonts/PT_Sans.ttf", "www/js/plugins/KotodamaChoices.js"] {
            assert!(second.added_files.iter().any(|p| p == rel), "{rel} should be added");
            assert!(!second.modified_files.iter().any(|p| p == rel), "{rel} must not be modified");
        }

        // Recording a repeat-run outcome is a harmless no-op for a correctly
        // added path without a snapshot (no false manifest-incomplete warning).
        BackupManager::record_modified_file(&proj, &game, "www/fonts/PT_Sans.ttf").unwrap();
        let manifest = BackupManager::try_load_manifest(&proj, &game).unwrap();
        assert!(manifest.added_files.contains(&"www/fonts/PT_Sans.ttf".to_string()));
        assert!(!manifest.modified_files.contains(&"www/fonts/PT_Sans.ttf".to_string()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_removes_compiled_sibling_when_rpy_hook_is_proven_owned() {
        let root = font_fixture("rpyc_sibling");
        let game = root.join("game");
        let proj = root.join("project");
        let hook_dir = game.join("game");
        let legacy_dir = hook_dir.join("tl").join("russian");
        fs::create_dir_all(&legacy_dir).unwrap();
        let hook_rpy = hook_dir.join("zz_kotodama_font.rpy");
        let hook_rpyc = hook_dir.join("zz_kotodama_font.rpyc");
        let legacy_rpy = legacy_dir.join("font_override.rpy");
        let legacy_rpyc = legacy_dir.join("font_override.rpyc");
        fs::write(&hook_rpy, "# Kotodama Cyrillic Font Override\ninit 999 python:\n    pass\n").unwrap();
        fs::write(&hook_rpyc, "compiled hook").unwrap();
        fs::write(&legacy_rpy, "# Kotodama legacy font override\n").unwrap();
        fs::write(&legacy_rpyc, "compiled legacy").unwrap();

        // Older manifests proved the .rpy hooks but never listed the compiled
        // siblings (which have no text marker).
        let manifest = BackupManifest {
            game_dir: game.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec![
                "game/zz_kotodama_font.rpy".into(),
                "game/tl/russian/font_override.rpy".into(),
            ],
        };
        BackupManager::save_manifest(&proj, &manifest).unwrap();

        FontFixer::restore_with_project(&game, &proj).unwrap();
        assert!(!hook_rpy.exists());
        assert!(!hook_rpyc.exists(), "compiled sibling of a proven hook must be removed");
        assert!(!legacy_rpy.exists());
        assert!(!legacy_rpyc.exists(), "compiled legacy sibling must be removed with its rpy");
        let _ = fs::remove_dir_all(&root);
    }
}
