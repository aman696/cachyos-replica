# kestrel-watch: a digest of what is new

`scripts/kestrel-watch` looks at RSS/Atom feeds, GitHub releases and web searches. Qwen writes one line about each new item. The result is a Markdown file per day in `~/.local/share/kestrel/digests/`.

## Start

1. `scripts/kestrel-watch --init` writes an example `~/.local/share/kestrel/watches.toml`.
2. Remove the `#` in front of what you want:

   ```toml
   [settings]
   first = 3             # the first run of a watch reports only its newest 3 items

   [[feed]]
   name = "Arch Linux news"
   url = "https://archlinux.org/feeds/news/"

   [[github]]
   repo = "searxng/searxng"

   [[search]]
   query = "CachyOS kernel"
   time_range = "week"   # day, week, month or year
   ```

3. `scripts/kestrel-watch --dry-run` shows what it finds. It does not use Qwen and saves nothing.
4. `scripts/kestrel-watch` writes the digest.

| Option | What it does |
|---|---|
| `--list` | Show the watches and when they were last read |
| `--no-summary` | Titles and links only, without Qwen; also works on battery |
| `--on-battery` | Run on battery power too |
| `--notify` | Desktop notification when there is something new (or `notify = true` under `[settings]`) |

## Good to know

- WARP must be running. Without it nothing is fetched, and the exit code is 3.
- On battery, or when Qwen is already in use, it does nothing. The next run catches up.
- You can open `kestrel` while a run is going: Qwen keeps running until the last one that uses it ends. The run then leaves the rest of its items for next time.
- If Qwen fails, you still get the titles and links, with the reason.
- An item counts as seen only after it is in the digest. If a run is stopped half-way, the next one repeats it.
- At most 30 items per run get a summary (`max_items`, up to 90); the rest are listed. Qwen is started once per 15 items.
- A search can report an old page as new, because it only knows which addresses it has already shown.
- Summaries come from web text and can be wrong or misleading. Open the link before you rely on one.
- Qwen gets no tools here, so text in a feed cannot make it run anything on the laptop.

## Run it every day

It is off by default. The files [`kestrel-watch.service`](kestrel-watch.service) and [`kestrel-watch.timer`](kestrel-watch.timer) are templates; the commands to turn them on and off are at the top of the first one.
