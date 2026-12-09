-- Catppuccin Latte's status colour, corrected.
--
-- The presets were checked against the pairs the picker enforced, and those did
-- not include `--publish` as text on the page: only the label printed on a
-- publish-filled button. Latte's green (#40a02b) is legible on a fill, at
-- 4.8:1 against its own light ink, but it is 2.96:1 against `--main` -- and the
-- app prints that colour as text (the "Connected" status, the saved line).
--
-- The pair is in `REQUIRED_PAIRS` now, so the picker refuses a new theme with
-- the same fault. This migration corrects the row already on a reader's disk.
--
-- Written as a replacement rather than an edit to 0006 on purpose: an applied
-- migration is frozen. sqlx keeps a checksum per file, so changing a byte of
-- 0006 makes the app refuse to start with "migration 6 was previously applied
-- but has been modified" -- which is exactly what happened when this fix was
-- first written the wrong way.
--
-- The colours: #2b7a2b measures 4.74:1 on this theme's page and 4.74:1 under
-- its own light ink, so the colour holds in both uses. The label flips from
-- dark ink to the theme's light ink, the same correction Everforest needed.
--
-- A reader's copy (made with "Save as") has a different theme_id and is
-- untouched: it is theirs, and the picker's new pair catches it when they next
-- edit it.

INSERT OR REPLACE INTO custom_themes (theme_id, name, tokens_json, mode) VALUES
    ('catppuccin-latte', 'Catppuccin Latte', '{"--main":"#eff1f5","--backdrop":"#dce0e8","--sidebar":"#eef0f4","--chat":"#eef0f4","--border":"rgba(76, 79, 105, 0.16)","--border-strong":"rgba(76, 79, 105, 0.32)","--text-1":"#4c4f69","--text-2":"#5c5f77","--text-3":"#5c5f77","--prose":"#4c4f69","--accent":"#7a2fd1","--on-accent":"#ffffff","--publish":"#2b7a2b","--on-publish":"#eff1f5","--danger":"#b30d31","--highlight-bg":"#ccd0da","--highlight-ink":"#4c4f69","--focus-ring":"rgba(122, 47, 209, 0.9)"}', 'light');
