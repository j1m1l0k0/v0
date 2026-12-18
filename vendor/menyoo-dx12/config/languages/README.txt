MENYOO DX12 - Language Packs Folder (menyooStuff\languages\)
============================================================

HOW TO SWITCH LANGUAGES:
- Open Menyoo DX12 in-game (F7 or RB/R1 + D-Pad Left).
- Go to Settings -> Menu Language and press Left/Right to cycle live between
  English (built-in, 0.00 ms bypass) and any *.json pack installed in this folder.
- Your choice is saved automatically in menyooStuff\menyooConfig.ini (`[ui] language`).
- Press Ctrl + F7 at any time to hot-reload edited or newly added language packs.

INCLUDED LANGUAGE PACKS (100% COMPLETE COVERAGE):
- en-US.json  -> English Complete Master Template (leave untouched for 0.00 ms built-in English)
- es-ES.json  -> Español
- fr-FR.json  -> Français
- pt-BR.json  -> Português (BR)
- tr-TR.json  -> Türkçe

HOW TO CREATE YOUR OWN LANGUAGE PACK:
1. Copy `en-US.json` (which contains 100% of every menu label, title, prompt & footer
   description) to `<code>.json` such as `de-DE.json`, `it-IT.json`, or `pl-PL.json`.
2. Edit `"code"`, `"name"`, and translate the values under `"strings"` using UTF-8.
   (Leave the English keys on the left side untouched!)
3. Missing keys automatically fall back to English — partial translations work cleanly.
