pub mod client;
pub mod llama;
pub mod styles;
pub mod tags;

pub use client::{LlmClient, LlmEndpoint, TranslationInputItem};
pub use llama::{LlamaLaunchConfig, LlamaServerProcess};
pub use styles::{
    append_glossary_prompt, append_glossary_with_characters, build_styles_prompt,
    build_translation_system_prompt, filter_relevant_glossary, normalize_gender_tag, AgeRating,
    GlossaryMatcher,
};
pub use tags::{
    check_entry_qa, clean_translation_output, has_unrestored_marker, is_untranslated_copy,
    peel_outer_tags, protect_tags, restore_tags, split_rpg_speaker_header, ProtectedText,
    RpgSpeakerHeader,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_prompt_toggles_cleanly() {
        let on = build_styles_prompt(
            &["uncensored".into(), "anime".into(), "gender".into()],
            AgeRating::Adult18,
        );
        assert!(on.contains("RAW/ADULT"));
        assert!(on.contains("STYLE [ANIME]"));
        assert!(on.contains("GENDER AGREEMENT"));

        let off = build_styles_prompt(&[], AgeRating::Adult18);
        assert!(!off.contains("RAW/ADULT"));
        assert!(off.contains("toggle is OFF"));

        let pg13 = build_styles_prompt(&[], AgeRating::AllAges12);
        assert!(pg13.contains("AGE RATING 12+"));
    }

    #[test]
    fn clean_translation_and_untranslated_checks_handle_edge_cases() {
        assert_eq!(clean_translation_output("thinking...</think>\nПривет"), "Привет");
        assert_eq!(clean_translation_output("```ru\nМир\n```"), "Мир");
        assert!(is_untranslated_copy("No", "No"));
        assert!(!is_untranslated_copy("No", "Нет"));
        assert!(is_untranslated_copy("こんにちは", "こんにちは"));
        assert!(!is_untranslated_copy("こんにちは", "Привет"));
    }

    #[test]
    fn tag_protection_and_qa_work() {
        let src = r"Hello \N[1], {color=#ff0000}hero{/color}!";
        let prot = protect_tags(src);
        assert!(prot.masked.contains("<x0/>"));
        let restored = restore_tags(&prot.masked.replace("Hello", "Привет"), &prot);
        assert_eq!(restored, r"Привет \N[1], {color=#ff0000}hero{/color}!");
        assert!(check_entry_qa(src, &restored).is_empty());
        assert!(!check_entry_qa(src, "Привет герой!").is_empty());
        assert!(check_entry_qa(
            "[General Equipment] A vest made of tanned hide.",
            "[Общее снаряжение] Жилет из дублёной кожи."
        ).is_empty());
        let prot_quote = protect_tags(r"\c[1]<<Okay, Ariana. I'll let you out.>>");
        assert!(prot_quote.masked.contains("Okay, Ariana."));
        assert_eq!(prot_quote.tokens, vec![r"\c[1]"]);

        let rpg_src = r"\>\C[11]Fairy\C[0] \C[3]Urp~♪";
        let rpg_prot = protect_tags(rpg_src);
        let corrupted_cjk = "〖KOTO0〗〖KOTO1〗Фея〖KOTO2〗 〖KOTO3〗Urp~♪";
        let rpg_restored = restore_tags(corrupted_cjk, &rpg_prot);
        assert_eq!(rpg_restored, r"\>\C[11]Фея\C[0] \C[3]Urp~♪");
        assert!(check_entry_qa(rpg_src, corrupted_cjk).iter().any(|w| w.contains("KOTO")));
        assert!(check_entry_qa(rpg_src, &rpg_restored).is_empty());

        // Legacy Cyrillic/distorted KOTO markers repair deterministically too
        let cyr_src = "\\>\\C[14]Alice\\C[0]\nBun. \\.Natural.";
        let cyr_prot = protect_tags(cyr_src);
        let cyr_tr = "[KKO_0]\\C[14]Алиса\\C[0]\nЗайка. ⟦Kото_3⟧Естественно.";
        let cyr_restored = restore_tags(cyr_tr, &cyr_prot);
        assert_eq!(cyr_restored, "\\>\\C[14]Алиса\\C[0]\nЗайка. \\.Естественно.");
        assert!(check_entry_qa(cyr_src, &cyr_restored).is_empty());

        // Multi-letter RPG Maker tags & tag multiplicity check
        let item_src = r"Adds + 5\ii[36] points and \C[1]A\C[0] \C[2]B\C[0]";
        let item_prot = protect_tags(item_src);
        assert_eq!(item_prot.tokens[0], r"\ii[36]");
        assert!(!check_entry_qa(item_src, r"Добавляет + 5\ii[36] и \C[1]А\C[0] \C[2]Б").is_empty());

        // Outer tag peeling & speaker header separation
        let (p1, c1, s1) = peel_outer_tags("\\C[13]\\P[1]\\C[0]\nAlice?");
        assert_eq!(p1, "\\C[13]\\P[1]\\C[0]\n");
        assert_eq!(c1, "Alice?");
        assert_eq!(s1, "");

        let hdr = split_rpg_speaker_header("\\>\\C[18]Mei\\C[0]\n\\{Huff!").unwrap();
        assert_eq!(hdr.open_tags, "\\>\\C[18]");
        assert_eq!(hdr.speaker, "Mei");
        assert_eq!(hdr.close_tags, "\\C[0]\n");
        assert_eq!(hdr.body, "\\{Huff!");
        let (bp, bc, bs) = peel_outer_tags(hdr.body);
        assert_eq!((bp, bc, bs), ("\\{", "Huff!", ""));

        assert!(is_untranslated_copy(
            r"\>\C[20]Naemera\C[0] Well, a deal's a deal.",
            r"\>\C[20]Naemera\C[0] Well, a deal's a deal."
        ));
        assert!(!is_untranslated_copy(
            r"\>\C[20]Naemera\C[0] Well, a deal's a deal.",
            r"\>\C[20]Наэмера\C[0] Ну, уговор есть уговор."
        ));
        assert!(!is_untranslated_copy("HP", "HP"));

        // Ren'Py python format expressions, conversion flags (!c), and indexed variables
        let fmt_src = "You have $['{0:.2f}'.format(stockbroker_account)] in cash, [pred.name!c]! Likes: [npcIdentity.likes[0]].";
        let fmt_prot = protect_tags(fmt_src);
        assert_eq!(
            fmt_prot.tokens,
            vec![
                "['{0:.2f}'.format(stockbroker_account)]",
                "[pred.name!c]",
                "[npcIdentity.likes[0]]",
            ]
        );
        let fmt_tr = restore_tags("У вас есть $<x0/> наличными, <x1/>! Нравится: <x2/>.", &fmt_prot);
        assert!(check_entry_qa(fmt_src, &fmt_tr).is_empty());

        // Hallucinated `%s` must fail QA when absent from source (while allowing real percentages)
        assert!(!check_entry_qa("Shit, are you {i}that{/i} paranoid?", "Черт, ты %s настолько {i}параноидальный{/i}?").is_empty());
        assert!(check_entry_qa("100% safe", "На 100% безопасно").is_empty());

        // Per-batch glossary filter excludes unrelated terms
        let terms = vec![
            ("Digest".into(), "Переварить".into()),
            ("Master".into(), "Господин".into()),
            ("Health Potion".into(), "Зелье здоровья".into()),
        ];
        let rel = filter_relevant_glossary(&terms, &["Use a Health Potion right now."]);
        assert_eq!(rel, vec![("Health Potion".into(), "Зелье здоровья".into())]);
        let none = filter_relevant_glossary(&terms, &["Masturbate", "Thorough digestion"]);
        assert!(none.is_empty());
        let matcher = GlossaryMatcher::new(&terms);
        assert_eq!(
            matcher.filter_relevant(&["Use a Health Potion right now."]),
            rel
        );
        assert!(matcher.filter_relevant(&["Masturbate", "Thorough digestion"]).is_empty());

        assert_eq!(normalize_gender_tag("f"), "female");
        assert_eq!(normalize_gender_tag("M"), "male");
        assert_eq!(normalize_gender_tag("neutral"), "neutral");

        let sys_base = build_translation_system_prompt(&["uncensored".into(), "gender".into()], AgeRating::Adult18, &[]);
        assert!(sys_base.contains("speaker"));
        assert!(sys_base.contains("PREVIOUS DIALOGUE CONTEXT"));
        let sys_ctx = append_glossary_with_characters(
            &sys_base,
            &[("Soraya".into(), "Сорайя".into())],
            &[("Soraya".into(), "female".into()), ("Игрок".into(), "neutral".into())],
        );
        assert!(sys_ctx.contains("Soraya => Сорайя [FEMALE]"));
        assert!(sys_ctx.contains("Soraya: FEMALE"));
        assert!(!sys_ctx.contains("Игрок:"));

        let item = TranslationInputItem::plain("Hello");
        assert_eq!(item.text, "Hello");
        assert!(item.prev_context.is_empty());
    }

    #[test]
    fn qa_detects_mixed_script_and_untranslated_english() {
        // Mixed Cyrillic+Latin in one token is always a translation artifact.
        assert!(
            check_entry_qa("Hello, you tiny pervert!", "Привет, ты перvert!")
                .iter()
                .any(|w| w.contains("Смешанное"))
        );
        assert!(check_entry_qa("Paddle", "Пaddle").iter().any(|w| w.contains("Смешанное")));
        // Untranslated ordinary English word left inside Russian text.
        assert!(
            check_entry_qa("You look kinda cute.", "Ты kinda мила.")
                .iter()
                .any(|w| w.contains("Непереведённое"))
        );
        // Proper names in Latin are fine.
        assert!(check_entry_qa("Hello, First!", "Привет, First!").is_empty());
        // Pure Russian translation passes cleanly.
        assert!(check_entry_qa("Hello, my friend!", "Привет, мой друг!").is_empty());
    }

    #[test]
    fn qa_detects_cjk_leftovers_from_a_russian_translation() {
        let warnings = check_entry_qa("Hello, friend!", "Привет, друг 你好!");
        assert!(warnings.iter().any(|w| w.contains("китайские или японские")));
        // CJK in the source is legitimate and must not be reported by itself.
        assert!(!check_entry_qa("こんにちは、友よ", "Привет, друг!")
            .iter()
            .any(|w| w.contains("китайские или японские")));
    }
}
