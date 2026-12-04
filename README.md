# PES 6 Daily Updater (`PES6DailyEdit`)

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/javierchileno33)

Desktop (GUI) and CLI tool written in **Rust** to keep your **Pro Evolution Soccer 6 Option File** (`KONAMI-WIN32PES6OPT`) updated daily with real-world squads, transfers, player bio data, shirt numbers, captains, modal formations, and starting lineups.

Tested with **Original PES 6**, **PECH 26**, and **PES 6 The Den Patch 30**.

## Download
Download `PES6DailyEdit.exe` from **[Releases](https://github.com/javierchileno33/pes6-daily-updater/releases/latest)** (portable Windows executable, no installation required).

---

## Credits & Acknowledgments

This project **would not exist without the incredible work of [@gvoze32](https://github.com/gvoze32)**, original creator of **[FL Daily Edit](https://github.com/gvoze32/fldailyedit)** for Football Life 2027 / 2026 and PES 2021.

Huge thanks to **gvoze32** for designing such a clean Rust architecture and publishing it under the **MIT** license, making it possible to reuse the multi-source scraping modules (`fl-sources`), text normalization/fuzzy matching (`fl-text`), file utilities (`fl-fs`), and the automated daily updater concept for **PES 6**.

Thanks also to **Compulsion** (*PESFan Editor*) and **PeterC10** (*COFPES-OF-Editor-6* / *PESEditor*) for documenting the binary format and encryption of `KONAMI-WIN32PES6OPT`.

---

## Features
- **League & Club Selector:** update all clubs or select specific teams/leagues from the GUI or via `--clubs`.
- **Transfers & Squads:** signings, loans, returns, and departures respecting PES 6's 32-player club squad limit.
- **Data sources:** **FotMob** (primary) for every matched club; **Transfermarkt** (17-factor OVR model) as manual backup — paste the club's Transfermarkt URL, or use the **TM** button to search it (the old "link a whole league" filler was removed: Transfermarkt now blocks automated league pages with an AWS WAF anti-bot check); **AI import** for the small leagues neither covers (see below). **Flashscore** supplies the lineups of the last 5 matches.
- **Real Starting XI & formation (v0.9):** among the last **5 finished matches**, the club's usual formation is found and the **last match played with it** is copied: every starter's real pitch location (FotMob `horizontalLayout`, Transfermarkt pitch drawing) becomes a PES 6 place with the game's own role codes and left/right side (RB on the right, LW on the left…), written to formations **A, B and C** with neutral attack/defence arrows. Each real starter goes to his exact place; a starter missing from the squad is created, or the best squad player for that place is used.
- **Choose the reference match:** in the GUI (*Formation and XI*) or with `--last-match`: **Usual formation** (most used formation in the last 5, copied from the last match played with it; default) or **Last match** (exact XI and formation of the most recent match). The choice is remembered.
- **Where new players are created:** *Safe slots (< 4414)* (any PES6.exe: empty slots, then duplicate/weakest free agents) or *Also use 4784–4999* (for PES6.exe patched with **ml5000** from PES 6 Editor AIo: the empty 4784–4999 slots are used before replacing any free agent). The GUI checks PES6.exe for the ml5000 patch; CLI: `--use-ids-4784`. The 32-players-per-club limit of PES 6 still applies.
- **English UI (v0.12):** the whole program — GUI, report, warnings, CLI help and the AI prompt — is in English (the old Spanish CLI flags `--ultimo-partido` / `--usar-ids-4784` still work as aliases).
- **Lineup consensus:** FotMob, Transfermarkt and **Flashscore** lineups of the same matches are paired (same day, or 8+ shared starters) and voted: formation and Starting XI by weighted majority, each player's place as a weighted average of the sources (measured pitch drawings count double); when two sources put a player far apart, the most reliable measured place wins and the report flags him. The report says per club which sources agreed, or why a club got no located lineup. A club found on Flashscore by name is only accepted when its lineups exist and 5+ of its starters are in the real squad (homonyms such as Recoleta of Chile vs Paraguay are rejected); paste the club's Flashscore URL in the GUI to fix a link by hand.
- **Flashscore (lineups):** results from the team's results page, lineups with explicit formation rows (goalkeeper first, each row listed right → left), covering Chile's Primera and Primera B. Finished matches are cached in `%LOCALAPPDATA%\PES6DailyEdit\cache\flashscore_events\`.
- **AI import (v0.11):** the **AI** button of a club (or **AI prompt (league)** for a whole league) copies a ready prompt — rules, the exact JSON format and the club's current squad in your save — to paste in ChatGPT, Gemini or Claude with web search on. Paste the answer in **Import AI answer**: it is read even with ```json fences, surrounding text, numbers as text or Spanish position names; each club is validated (≥11 players, XI of 11 squad names, valid formation) and stored in `%LOCALAPPDATA%\PES6DailyEdit\ai_imports.json`. AI data is used only for clubs with no FotMob match and no Transfermarkt link, is labelled "AI, unconfirmed" in the preview, and only releases players when the AI marked the squad as complete.
- **Fallbacks:** the last formation recorded on Transfermarkt; then one derived from a balanced XI. Without locations, the lineup optimizer is side-aware (preferred foot/side).
- **Automatic Missing Player Creation:** creates missing real-world players in free Option File slots (without touching national teams or other clubs) with realistic stats scaled by country, division tier, and minutes played.
- **Shirt Numbers, Captains & Formations:** real shirt numbers (`1..99`), captains, and tactical formations (`4-3-3`, `4-2-3-1`, `4-4-2`, `4-1-4-1`, `3-5-2`, `3-4-3`, `5-3-2`, etc.) with 2-opt Starting XI + bench optimization.

## Safety
- Verifies all 10 block checksums and Option File structural integrity before and after writing.
- Creates an **automatic backup** in `%LOCALAPPDATA%\PES6DailyEdit\backups\` before modifying your file.
- Includes **Preview (dry run)** mode and detailed reports in `%LOCALAPPDATA%\PES6DailyEdit\reports\`.

## Usage
1. **Close PES 6.**
2. Open `PES6DailyEdit.exe`.
3. It auto-detects `KONAMI-WIN32PES6OPT` (including patch folders like `PECH26` or `PES 6 The Den Patch 30`), or select it via **Browse...**.
4. Click **Preview (dry run)** or **Update Option File**.

### CLI Usage
```powershell
# Inspect an Option File (clubs, players, free slots)
PES6DailyEdit.exe inspect --save "C:\path\to\KONAMI-WIN32PES6OPT"

# Dry-run preview without modifying the file
PES6DailyEdit.exe run --save "C:\path\to\KONAMI-WIN32PES6OPT" --preview

# Update specific clubs only
PES6DailyEdit.exe run --save "C:\path\to\KONAMI-WIN32PES6OPT" --clubs "Colo-Colo,Real Madrid" --preview

# Update Option File (FotMob only, skip cross-check: add --no-cross-check)
PES6DailyEdit.exe run --save "C:\path\to\KONAMI-WIN32PES6OPT"
```
