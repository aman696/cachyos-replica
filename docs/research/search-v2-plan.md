# Search v2: a research engine for Aman's own harness

Status: **plan**, 2026-12-19. Nothing here is built yet. Pi is only a stand-in harness. Aman will build his own harness, and the search and research engine moves into it. This plan therefore splits the searcher into a **harness-independent engine** with a small, stable tool interface, and lists what to improve inside it, in priority order.

## 1. Where we are (measured)

From M6.6, S6 (first runs) and the agent comparison (3 questions, short profile, 2026-12-19):

| Measure | Script scout | Agent scout |
|---|---|---|
| Verified notes per run | 9.3 | 7.0 |
| Sources per run | 3.3 | 2.3 |
| Notes dropped as "quote does not support claim" | ~35% of candidates | ~40% |
| Onion pages that were offline when opened | 5 of 5 in Q2 | similar |
| Page text Qwen sees | first 12,000 characters | 6,000-character parts, on request |
| Time per run | 80–120 s | 100–130 s |

Main weaknesses:
1. It reads too few pages and only the start of each, with no ranking of passages.
2. Extraction keeps menus and footers, and inline links run together.
3. Qwen's claims run wider than its quotes.
4. Nothing checks the final report against its notes. One report attributed a site to Amnesty with no note saying so.
5. There is no idea of agreement between sources, source quality or freshness.
6. Ahmia lists dead onion sites.

## 2. Target architecture

```
        your harness (owns the conversation and the model)
               │  tool calls (JSON Schema), or JSON actions over plain chat
               ▼
 ┌──────────── research engine (Python package, inside the scout VM) ─────────────┐
 │ tools:    search · open · read · find · note · check · report_check · status    │
 │ ─────────────────────────────────────────────────────────────────────────────── │
 │ 1 retrieval  engines/* plug-ins, query expansion, languages, official lists     │
 │ 2 fetch      https-first, parallel, per-run cache, archive fallback             │
 │ 3 extract    main content (trafilatura) + date/author/lang, tables, links       │
 │ 4 index      per-run SQLite FTS5 (BM25) over passages + small reranker (CPU)    │
 │ 5 evidence   verbatim quote, claim support, cross-source agreement, tiers, dates│
 │ 6 synthesis  report from notes; every sentence checked against its citations    │
 │ 7 strategy   script (breadth) · agent (depth) · hybrid; budgets; plan tracker   │
 └─────────────────────────────────────────────────────────────────────────────────┘
               │ dossier.jsonl / report.md (+ page snapshots)
               ▼
        host gate (unchanged role: untrusted input, checked, inert, approved by Aman)
```

Rules that stay the same regardless of harness:
- The engine never executes anything the model writes.
- `open` only takes ids the engine showed.
- Everything leaves the VM through the gate.
- Network modes stay as they are: WARP for surface search, Tor for onion search and onion pages.

## 3. The interface your harness will call

The tools are defined once as JSON Schema, usable with native function calling **or** with the JSON-action mode we use now. Every result is plain JSON with stable ids.

| Tool | Input | Output |
|---|---|---|
| `search` | `kind` (web/onion), `q`, optional `lang`, `category`, `page` | results `R#`: title, url, snippet, engine, label, last-seen |
| `open` | `id` (R#/L#) | page `P#`: title, date, lang, tier, best passages for the current question, links `L#` |
| `read` | `page`, `part` or `around` (passage id) | more text |
| `find` | `q` (keywords), optional `page` | top passages across all opened pages (BM25 + reranker) |
| `note` | `page`, list of `{claim, quote}` | per note: accepted / rejected with where it stopped matching / unsupported |
| `check` | `claim` | notes that support it, notes that contradict it, number of independent sources |
| `report_check` | draft report | sentences without support, wrong citations, claims supported by only one source |
| `status` | none | budgets left, sub-questions open or answered, notes per source |

A harness-neutral `Engine(job, chat=None)` object holds the state. `chat` is only needed for the engine's own small model calls (claim support, report check), and the harness can provide it, so the engine never talks to a model on its own. The current `scout.py` and `agent_scout.py` become two **strategies** built on this engine, and your harness becomes a third.

## 4. Improvements, in order

### P1: quick wins (about 1–2 days; biggest effect per hour)
| # | Change | Expected effect | Needs |
|---|---|---|---|
| 1 | **Passage ranking inside pages**: split pages into ~800-character passages, rank by BM25 against the question and sub-question (FTS5 is already in the VM), and show Qwen the top passages, not the first 12,000 characters | more relevant notes from the same pages; facts deep in long pages get found | nothing new |
| 2 | **Main-content extraction with trafilatura** (date, author, language included) | less noise in Qwen's context; page dates for freshness | **download**: trafilatura wheels into the scout image (verified, like Pi's npm lock) |
| 3 | **Report check**: each report sentence goes back to Qwen with only its cited notes ("supported? yes/no"); unsupported sentences get marked | stops errors like the Amnesty one | nothing new |
| 4 | **Narrower claims**: prompt rule "the claim may only restate the quote", plus 2 examples | fewer of the ~35–40% dropped notes | nothing new |
| 5 | **Ahmia freshness**: skip results not seen for more than 7 days, and prefer `verified` labels | fewer dead onion pages (Q2: 5/5 were dead) | nothing new |
| 6 | **Parallel fetch**: 3 downloads at a time while Qwen reads the previous page | runs about 30–40% faster (most time is Tor waiting) | nothing new |

### P2: evidence quality (about 3–5 days)
| # | Change | Effect |
|---|---|---|
| 7 | **Cross-source agreement**: group notes by claim (BM25 or a small embedding), count independent sites (different domains and owners), and show "confirmed by 3" or "single source" | the reader sees what is solid and what isn't |
| 8 | **Source tiers**: official/primary (the organisation's own site or onion), established outlet, NGO/academic, blog/forum, unknown. Tier rules live in a small editable file; onion pages of a known organisation count as primary when their address matches the official list | weak sources stop dominating, as torblog did in Q1 |
| 9 | **Freshness**: page date from metadata, flag pages older than N years, prefer newer ones for "current" questions | fewer outdated answers |
| 10 | **Contradictions**: notes on the same claim that disagree get shown side by side in the report | honest uncertainty |
| 11 | **Small reranker on CPU** (e.g. a MiniLM-class cross-encoder, ~80 MB) after BM25, for `find` and for choosing passages. The GPU stays with Qwen | better passage choice than BM25 alone. **Download** of model weights; measure CPU time first (one report: 8.6 s for 10 chunks with a larger model on CPU, so start with a small model) |
| 12 | **Page snapshots in the export**: the extracted text of every page with a note, so the host gate re-checks every quote itself | the gate no longer trusts the VM's `verified` flag |

### P3: finding more (about 1 week)
| # | Change | Effect |
|---|---|---|
| 13 | **Query expansion**: 2–3 phrasings per sub-question; site-specific queries (`site:org`) for official sources | wider coverage |
| 14 | **Languages**: queries in the local language for country-specific questions (Persian, Russian, Chinese, Arabic…); Qwen translates, and quotes stay in the original language with a translation alongside | finds local sources |
| 15 | **Official lists as engines**: SecureDrop directory API, organisations' "our onion address" pages; checks that an onion address matches the official one | primary-source verification of onion services |
| 16 | **Archive fallback**: web.archive.org for dead or Tor-blocked pages, labelled as an archived copy with its date | Amnesty-type blocks stop costing a source |
| 17 | **Result pages 2–3** when page 1 is weak; SearXNG categories (news, science, Wikipedia) | depth for hard questions |
| 18 | **Sub-question tracker**: the plan is a list of sub-questions with status (open / partly answered / answered) that both strategies update; the run ends when all are answered or the budget is spent | the agent stops wandering; the script scout targets the gaps |

### P4: engine split and harness readiness (about 1 week, in parallel with P2/P3)
| # | Change |
|---|---|
| 19 | Move the code into a package `search/engine/` (retrieval, fetch, extract, index, evidence, synthesis) with the tool layer above it; `scout.py` and `agent_scout.py` become thin strategies |
| 20 | Tool schemas in one JSON file, plus a reference adapter for (a) native tool calling and (b) JSON actions |
| 21 | Engine state can be saved and resumed (`state.json`), so a harness can pause a long research job and continue it |
| 22 | Optional long-term research library on the host: approved dossiers indexed (FTS5), so later research can start from earlier verified notes. Opt-in per job, never automatic |
| 23 | Versioned output schema (`dossier v2`: tier, date, lang, agreement, snapshot hash), and the gate checks the version |

### P5: measuring (ongoing)
| # | Change |
|---|---|
| 24 | **Answer keys** for the 20 S6 questions (5–10 facts each that a good answer must contain), scored automatically by fact match and by Aman spot checks |
| 25 | A regression bench: every engine change runs 6 fixed questions and must not get worse on facts found, wrong claims, or time |
| 26 | Track per run: facts found / key, wrong-claim rate, single-source share, onion share, seconds, Qwen tokens |

## 5. Native tool calling vs. JSON actions

- **Now:** JSON actions over plain chat. This works without changing the relay, and the parser handles Qwen's format slips.
- **With your harness:** native tool calling is cleaner (fewer format errors, structured arguments). It needs the relay to allow a second, fixed set of tool names (`search, open, read, find, note, check, report_check, status`) for research sessions only. Pi sessions keep `read/bash/edit/write`. That's a small, testable relay change, but it widens the relay, so it **needs Aman's OK** when the harness is ready.

## 6. What this needs from Aman
1. Approval for **downloads into the scout image**: trafilatura and its dependencies (P1-2), and a small reranker model (P2-11). Both would be verified by hash like Pi.
2. Later: the relay tool set for native tool calling (section 5).
3. The order: I suggest P1, then P2-7/8/12, then P4, then the rest.

## 7. Lessons from existing dark-web agents (checked online 2026-12-19)

| Project | What it is | How it works |
|---|---|---|
| **Robin** (MIT; presented at DEF CON; ~4–6k GitHub stars) | AI dark-web OSINT tool, also offered as an MCP server | LLM turns the question into short keywords, then searches several onion engines in parallel over Tor, then the LLM filters results by title and snippet, then scrapes the chosen pages over Tor, then the LLM writes a summary. Works with cloud models or Ollama |
| **SICRY / OnionClaw** | A Tor access layer for agent frameworks (LangChain, CrewAI) and an agent "skill" built on it | Gives the agent raw tools: search across ~18 onion engines, fetch any onion page, rotate Tor identity. Borrows Robin's "≤5-word query" step. OnionClaw itself calls it "a complete autonomous dark web operation loop" (dual-use) |
| **Darkdump, OnionSearch** | Non-AI scrapers | Query many engines at once (Ahmia, Tor66, OnionLand, Excavator…) and optionally scrape each result |
| **Dizzy (QCRI), Mimir (2025), Pastor-Galindo (2024)** | Academic onion crawlers | Clusters of Tor clients, about 30 pages/min per crawler, re-crawling for liveness. Seeded from onion search engines. Many duplicates and mirror sites |
| **Ahmia** | Onion search engine | Scrapy crawler; a public child-abuse blacklist (MD5 hashes of domains); since Oct 2023 it also filters all sexual searches; respects robots.txt |
| **DarkBERT** (KAIST, ACL 2023) | A language model pre-trained on dark-web text | For classification (for example detecting ransomware leak sites), not an agent; access limited to academic research |

**What we already do better:**
- The model can't execute anything, and it can't fetch a URL it typed.
- Every quote is checked against the page, and every export passes a host gate.
- Everything runs in a throwaway VM with no access to the host.
- Only the local model is used. Robin and similar tools often send dark-web content and queries to cloud models.

**What to take from them:**

| # | Change | Why |
|---|---|---|
| 27 | **More onion engines as plug-ins** (vet each one first: does it filter abuse content, is it stable, can its HTML be parsed) | Robin and Darkdump fan out over 6–18 engines; we use 2. Each engine is small and flaky, so breadth matters |
| 28 | **Engine health check**: test each engine at run start with a known query; skip dead ones and log them | Onion engines change address and go offline often |
| 29 | **Liveness pre-check** of onion results (parallel, short timeout) before the model sees them, so only live sites are offered | A 2018 study found only ~1,500 of 20,000 seed onion sites online (~7.5%); in our Q2, 5 of 5 were dead |
| 30 | **Mirror and clone detection**: fingerprint page text and collapse mirrors; check onion addresses against official lists (SecureDrop directory, the organisation's own site) and flag look-alike addresses | Duplicates are common, and phishing clones of real onion sites are a real danger for sources |
| 31 | **A new Tor circuit per site** (SOCKS isolation per host, which we already support per session) | The tools above rotate identity; sites can't link visits |
| 32 | Keep **our stop-list and the gate in front of every engine**, since most onion engines don't filter like Ahmia | Safety stays independent of engine quality |

Sources: Robin https://github.com/apurvsinghgautam/robin · SICRY https://github.com/dublen5269/Sicry · OnionClaw https://github.com/JacobJandon/OnionClaw · Darkdump https://github.com/josh0xA/darkdump · Dizzy https://arxiv.org/abs/2209.07202 · Mimir https://arxiv.org/html/2504.16836v1 · Pastor-Galindo 2024 https://arxiv.org/html/2401.13320v1 · Visible darknet 2018 https://arxiv.org/pdf/1811.01348 · Ahmia https://en.wikipedia.org/wiki/Ahmia · DarkBERT https://arxiv.org/abs/2305.08596

## References
- Yamada et al., *An Open and Reproducible Deep Research Agent* (reranker, then a summariser with citation markers, with bad citations filtered): https://arxiv.org/html/2512.13059v1
- Local Deep Research (Ollama + SearXNG, fully local): https://pypi.org/project/local-deep-research/
- agentic-research-engine (SearXNG + trafilatura + hybrid BM25/dense + cross-encoder + Chain-of-Verification): https://socket.dev/pypi/package/agentic-research-engine
- Trafilatura evaluation, and Bevendorff et al. 2023 (Readability, Trafilatura and DOM Distiller the most robust extractors): https://trafilatura.readthedocs.io/en/latest/evaluation.html
- Reranking on CPU, cost and alternatives: https://dev.to/felipearaujobs/replacing-cross-encoder-reranking-with-a-weighted-hybrid-score-31ba, https://alivedise.github.io/backend-engineering-essentials/ai-backend-patterns/retrieval-reranking-and-hybrid-search
