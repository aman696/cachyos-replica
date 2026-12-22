# Scheduled tasks

A scheduled task is a prompt that Qwen runs by itself at set times, for example "what is new on this website?". Nobody watches such a run, so it can only read. The results wait in an inbox.

## Set up

1. `kestrel schedule --init` writes an example `~/.local/share/kestrel/schedules.toml`, if there is none yet.
2. Add your tasks at its end (the `[settings]` part is there already):

   ```toml
   [[task]]
   name = "arch-news"
   schedule = "daily 09:00"
   prompt = "Open https://archlinux.org/news/ and tell me what is new. Say if I must do something by hand."
   ```

   `kestrel schedule list` shows the tasks and when each one is next due. `kestrel schedule run arch-news` runs one now.
3. Turn on the timer, if tasks should also run while kestrel is closed. It is off by default. The files [`kestrel-schedule.service`](kestrel-schedule.service) and [`kestrel-schedule.timer`](kestrel-schedule.timer) are templates; the commands are at the top of the first one:

   ```bash
   cd ~/cachyos-replica
   mkdir -p ~/.config/systemd/user
   cp docs/usage/kestrel-schedule.service docs/usage/kestrel-schedule.timer ~/.config/systemd/user/
   systemctl --user daemon-reload
   systemctl --user enable --now kestrel-schedule.timer
   ```

   Look at the log: `journalctl --user -u kestrel-schedule.service -n 30`. Turn it off: `systemctl --user disable --now kestrel-schedule.timer`.

You can also just say it in a normal laptop chat: "check the Arch news every day at 9", or "every morning when I turn you on, search for X and Y". Qwen then adds the task, without the file or the timer. The morning one runs at the first start of kestrel after 05:00, once a day; `/schedule run NAME` runs it now. The result appears in the chat, and you can ask about it: "what did my morning search find?" If the chat holds text from the web, kestrel first shows you the whole task and asks; the same goes for removing one.

## Settings

Under `[settings]`:

| Key | Default | Meaning |
|---|---|---|
| `min_battery` | `35` | On battery, run only with at least this many percent (0 to 100) |
| `catch_up_on_start` | `true` | Run what is due inside kestrel: when it opens, and every 5 minutes while it is open and idle |

Under each `[[task]]` (at most 50):

| Key | Default | Meaning |
|---|---|---|
| `name` | needed | 1 to 40 characters: `a-z`, `0-9`, `_`, `-`. Each name only once |
| `schedule` | needed | `daily 09:00`, `weekly mon 09:00`, `interval 6h` (1 to 168 hours) or `once 2027-01-15 18:00`. Local time |
| `prompt` | needed | What to do, up to 4,000 characters |
| `tools` | `"web"` | `"none"`: no tools. `"web"`: search and read websites, look up saved notes and earlier chats. `"readonly"`: the same, and read files on the laptop |
| `profile` | `"short"` | Depth of research: `"plain"`, `"short"` or `"deep"` |
| `low_ram` | `true` | Start Qwen with less RAM (slower). No effect if Qwen is already running |
| `notify` | `"on_change"` | `"on_change"`: a result and a notification only when something is new. `"always"`: after every run. `"never"`: results go to the inbox without a notification. Inside kestrel you always get one line in the chat instead |
| `paused` | `false` | `true`: do not run it |
| `cwd` | `/` | Folder where the file tools start, as a full path. Only with `tools = "readonly"` |
| `created` | | Written by kestrel. Leave it alone |

A mistake anywhere in the file stops all tasks. The error names the line or the task. Unknown keys are mistakes too.

`interval` uses fixed times, multiples of that many hours in UTC. It does not count from the last run. A `once` task is paused after it has run.

## Three ways a task runs

| Way | When |
|---|---|
| Timer | Looks every 15 minutes and runs what is due. Does nothing while a kestrel is open (also an idle one) or Qwen runs |
| Inside kestrel | Runs what is due when kestrel opens, and every 5 minutes while it is idle. Only in laptop mode, and not while a second kestrel is open. Not for one-off questions such as `kestrel "question"` |
| `/schedule run NAME` | Now, whatever the battery level, also when it is paused. From the shell, `kestrel schedule run NAME` refuses on a low battery (`--on-battery` overrides that), and when the task is paused or Qwen is in use (`--force`) |

Inside kestrel you come first: when you send a message, switch the model, compact or quit, the background task stops at once. It starts again from the beginning after a minute without work. Esc (with an empty input line) stops scheduled runs until you open kestrel again; `/schedule run NAME` still works. A run by the timer is not stopped when you open kestrel. A task stopped this way does not count as failed.

## Battery and missed times

- On AC power, tasks always run. On battery, the timer runs them from `min_battery` upwards.
- Inside kestrel, Qwen is running anyway, so 15% is enough (or `min_battery`, if that is lower).
- With too little battery, nothing is lost: the task stays due and runs at a later look.
- Four days offline give one run, not four.
- A run that fails, or finds WARP down, is tried again after at least 15 minutes, at most three tries for each planned time. After that the task waits for its next time.

## Inbox

When kestrel opens, one line tells you how many new results there are.

| In kestrel (laptop mode) | What it does |
|---|---|
| `/schedule` | List the tasks |
| `/schedule inbox` | Results you have not read |
| `/schedule open N` | Show result N and mark it as read |
| `/schedule pause NAME`, `/schedule resume NAME` | Stop a task for now, or go on |
| `/schedule delete NAME` | Remove the task |

`kestrel schedule inbox` shows the unread ones in the shell. The results are Markdown files in `~/.local/share/kestrel/schedules/runs/`.

With `notify = "on_change"`, Qwen sees the last result (up to 4,000 characters) and decides whether anything important changed. If not, there is no file and no notification.

## Examples

```toml
# A website
[[task]]
name = "exam-dates"
schedule = "weekly mon 08:00"
prompt = "Open https://example.org/exams and list all dates. Follow the links to the single exams if a date is missing."

# Releases
[[task]]
name = "searxng-releases"
schedule = "daily 09:00"
prompt = "Open https://github.com/searxng/searxng and tell me what changed since the last result."

# Papers
[[task]]
name = "papers"
schedule = "weekly fri 17:00"
prompt = "Find new papers of this week about GaN power converters. For each: title, link, one sentence."
profile = "deep"
notify = "always"

# TODOs in a local repo
[[task]]
name = "todo-check"
schedule = "weekly sun 18:00"
prompt = "Search this folder for TODO and FIXME. List the five most important ones with file and line."
tools = "readonly"
cwd = "/home/you/project"
```

For a plain list of new feed items or releases, [kestrel watch](watch.md) is simpler. `scripts/kestrel-schedule tick --with-watch` also starts it, at most once a day, if `watches.toml` has active entries. To use that, add `--with-watch` to `ExecStart` and leave `kestrel-watch.timer` off.

## What a run can never do

- Run commands, or write, change or open files for you.
- Save or delete notes, or add, change or remove scheduled tasks.
- Use your desktop: computer use and all servers in `mcp.toml` are off.
- Use the dark web. Web access goes only through WARP, never to addresses on your own network.
- Read keys, passwords or browser profiles that kestrel recognises as private.

`tools` takes only `none`, `web` and `readonly`. Anything else is an error. kestrel itself writes the result, the inbox and its own notes about the runs.

## Limits

- **Web text can be wrong, or try to give Qwen orders.** The run cannot change anything, but its result can be wrong or misleading. Open the source before you rely on it.
- **Your files go to no cloud model:** Qwen runs on this laptop. But parts of what it read can leave in a web search. With `readonly`, searches with long unbroken strings (40 characters or more) are refused. With `web`, searches after a look at your notes are not checked. In both cases Qwen can then only open addresses from your prompt, search results or opened pages, and at most 10 page links. Do not point `readonly` at secret folders. `cwd` is where it starts, not a fence.
- **WARP must be running** for `web` and `readonly`. If it is down for all three tries, that time is skipped; a `once` task then needs `/schedule run NAME`.
- **A new task does not run at once.** It waits for its next time. A task written by hand counts from when kestrel or the timer first sees it. Exception: a `once` time that is already over runs at the next look.
- **The timer needs you to be logged in**, unless lingering is on for your user (`loginctl enable-linger`). It does not wake a sleeping laptop.
- If a result cannot be saved (disk full), kestrel runs no more scheduled tasks until you open it again.
- After `/schedule resume`, a task whose time passed while it was paused is due at once.
- One run may take 15 minutes. After that it is stopped and counts as failed.
- Times are not exact: the timer looks every 15 minutes, with up to 2 minutes of delay, and a task waits while you use Qwen.
