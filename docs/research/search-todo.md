# Deep search: improvement to-do

The prioritised plan for the harness-independent engine is in [search-v2-plan.md](search-v2-plan.md).

What we learned from M6.6 and the first S6 runs (2026-12-19), and what to improve across the whole searcher. This covers both scouts, the engines, page reading, checking, the gate, testing and ease of use. Nothing here is started.

Legend: **[S]** short (under an hour), **[M]** medium, **[L]** large, **[A]** needs Aman's decision first.

## 1. Finding sources
- [ ] **[S]** Skip Ahmia results not seen in the last 7 days (Ahmia shows "last seen"). In Q2, all 5 onion sites it tried were offline.
- [ ] **[S]** Use SearXNG categories (news, science, Wikipedia, IT) and let a query pick one.
- [ ] **[M]** Query variety: several phrasings per sub-question, and the local language for censored countries (Persian, Russian, Chinese and so on).
- [ ] **[M]** Use official lists as sources: the SecureDrop directory API, the Tor Project's list of onion services, and organisations' own "our onion address" pages.
- [ ] **[M]** Read past page 1 of search results when page 1 is weak.
- [ ] **[M]** Archive fallback: read web.archive.org when a page is dead or blocks Tor. Amnesty blocked Tor (403) in Q3.
- [ ] **[A]** Clear-web pages that block Tor: allow those fetches over WARP inside a Tor session? This would break the "never mix WARP and Tor" rule (ADR 0012), so it's Aman's call.
- [ ] **[M]** Optional PDF-to-text plug-in, run inside the VM, with size limits.
- [ ] **[S]** A template for new engine plug-ins, plus a short guide to adding one.

## 2. Reading pages
- [ ] **[M]** Extract the main content: drop menus, footers and cookie banners before Qwen sees the page.
- [ ] **[S]** Fix inline links running together in extracted text (seen: "Guardian SecureDrop pageAbout us").
- [ ] **[M]** Long pages: summarise every part, not just the first 12,000 characters (script scout).
- [ ] **[S]** Record each page's date (from meta tags or the page itself) and flag old pages.
- [ ] **[M]** Detect a page's language, translate non-English quotes into the note, and keep the original quote for checking.

## 3. Checking facts
- [ ] **[M]** Check the final report against its notes. One report called a site "Amnesty's" when no note said so.
- [ ] **[M]** Cross-checking: mark facts confirmed by 2 or more independent sites, and show single-source facts separately.
- [ ] **[M]** Source quality: tag sources as official/primary, established outlet, third-party blog or unknown, and show the tags in gate.md. In Q1, most of the "how to verify" advice came from a third-party blog.
- [ ] **[S]** Teach both scouts to write narrower claims (3–5 notes per run were dropped as unsupported).
- [ ] **[M]** Gate re-check: export page text snapshots so the host can re-verify every quote itself instead of trusting the VM's `verified` flag.
- [ ] **[M]** Flag contradictions between notes in the report.

## 4. The two scouts
- [ ] **[M]** Hybrid mode: the script scout for breadth (plan, search, read), then the agent scout for follow-up (follow links, fill gaps).
- [ ] **[S]** Script scout: let Qwen choose "follow a link on this page".
- [ ] **[S]** Agent scout: a few example turns in the prompt, and a sub-question checklist it keeps up to date.
- [ ] **[M]** Agent scout: find out why it opened onion pages but kept no onion notes (all 3 reruns).
- [ ] **[A]** Native tool calling for the agent. This needs a second, fixed set of research tools in the relay, which deliberately refuses "fetch" today.
- [ ] **[M]** Test deep mode (4 rounds, 60 pages) live; only short and plain have been run.
- [ ] **[S]** Compare the normal and abliterated models on the same questions.

## 5. Speed
- [ ] **[M]** Fetch pages in parallel (2–4 at a time) while Qwen works on the previous page.
- [ ] **[S]** Try Qwen with 2 slots (`--slots 2`) for parallel summaries.
- [ ] **[S]** Measure how much time goes to Tor versus Qwen per run, and tune timeouts (90 s for onion).

## 6. Privacy and safety
- [x] Decided by Aman (2026-12-19): surface-web searches go through SearXNG on WARP on purpose (speed); Tor is for onion/dark-web searches and page downloads. Not a leak.
- [x] WARP drop window, tested 2026-12-19: when WARP disconnects, its proxy port 40000 closes, so connections fail (curl exit 7) and nothing goes out directly. Fail-closed; no change needed. (Original item: the filter re-checks WARP every 60 s. Check what WARP's proxy port does while disconnected; if it could pass traffic directly, check before each connection.)
- [x] Decided by Aman (2026-12-19): job files on `/mnt/shared` being readable from Windows is acceptable.
- [ ] **[S]** A new Tor circuit per site, not only per session.
- [ ] **[S]** Delete job transcripts and page lists after N days (they're stored in `/mnt/shared/AI/vm/cachy-research-jobs`).
- [ ] **[S]** Review the stop-list with test phrases, including false positives on legitimate pages.
- [ ] **[M]** Run the builder step live once (`approve`, `build`, then Pi in a no-network VM); only its unit tests exist so far.
- [ ] **[S]** Log the exit IP (Tor/WARP) once per run in run.json and gate.md.

## 7. Testing and measuring
- [ ] **[M]** Finish S6: the remaining 34 runs, plus agent-scout and abliterated runs on the same questions.
- [ ] **[M]** Answer keys: for each test question, a short list of facts that should be found, so we measure correctness and not just note counts.
- [ ] **[S]** A simple scoring sheet for Aman's manual review (useful / wrong / unsupported per note).

## 8. Ease of use
- [ ] **[S]** Show progress while `cachy-research run` works (step, search, page).
- [ ] **[S]** `cachy-research show NAME`: print the gate report with colours.
- [ ] **[S]** Put `~/cachyos-replica/bin` on PATH (`fish_add_path`), with Aman's OK.
- [ ] **[S]** Fix or remove the old `qwen-code` fish function (its script `/mnt/shared/llm-work/qwen-code.sh` is gone).
- [ ] **[S]** Docs: an ADR for the scouts and the gate, plus USAGE and CHANGELOG entries.
