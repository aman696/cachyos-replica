# Skills and packs

Both work in laptop mode with all tools only, in the terminal and in `kestrel gui`. VM and dark web modes, scheduled tasks, `kestrel watch` and `--tools none|web|readonly` have neither.

## Skills

A skill is a folder with instructions for a special task: a `SKILL.md`, and often files that it refers to (the Agent Skills format that other agents use, too). Somebody else usually wrote it.

1. Copy the folder into `~/.local/share/kestrel/skills/`. A whole downloaded repository works, too: skills in `skills/X/`, `.agents/skills/X/` or `.claude/skills/X/` are found.
2. `/skills` shows what is there. Everything new is **off**. Read the `SKILL.md`, then `/skills on NAME`.
3. From the next chat on (at once, if the chat is empty) Qwen sees its name and description, and opens it when a task fits.

| Command | What it does |
|---|---|
| `/skills` | All skills: state, size, folder, description, and what cannot be used and why |
| `/skills on NAME`, `/skills off NAME` | Turns one on or off. Off works at once |
| `/skill NAME QUESTION` | Uses one for this question, also one that is off. It is not turned on by this |
| `/skill NAME` | The same for your next question; `/skill` alone takes it back |

In `kestrel gui`: menu, Skills. A click turns one on or off. All of this also works while the model still loads; a question with `/skill` then waits like any other message.

**Changed.** Turning a skill on counts for its files as they are then. After any change it is off again, and the list says `changed`. Look at it and turn it on again.

**What a skill cannot do.** Its text counts as text from the web. It never answers a question of kestrel, and it brings more of them. Once one is open, kestrel asks before:

- a download is run, a command sends something out, a task is planned or a window is used, as after a web page;
- keys, passwords, browser data or `.env` files are read or changed.

Ordinary files and commands need no extra yes, so a skill can do normal work. A chat in which any skill is on also asks before something is sent out, because the description is a stranger's text as well.

Only you can turn a skill on. kestrel asks before Qwen touches (apart from reading a skill that is on) the folders `skills/`, `packs/` or the file `skills.json`, and it puts `skills.json` back if a step of Qwen changed it. It compares before and after each step, so a program that Qwen left running in the background could change the file later, between two steps, without being noticed. At the start of a chat one line says which skills are on.

**Limits.** Commands are judged by their words. A program that hides a path, or a script inside the skill that Qwen runs, is not seen through: laptop mode has no sandbox. A program that keeps running after the answer could also change `skills.json` later; you would see that in the line at the start of the next chat. So read a skill before you turn it on, above all its scripts.

Sizes: at most 1,000 files and 30 MB for one skill, 1 MB for a file that Qwen reads, 40,000 characters at a time. Links are not followed. A line with name and description takes at most about 200 characters, all together 2,000.

## Packs

A pack is a short file of **your own** notes for a subject: versions, pins, rules of a project, one or two good examples.

| Command | What it does |
|---|---|
| `/pack new NAME` | Makes `~/.local/share/kestrel/packs/NAME.md` for you to fill in |
| `/pack NAME` | Loads it for this chat. In the middle of a chat it goes along with your next question |
| `/pack` | Lists your packs |
| `/pack off` | Takes all packs out of this chat |

`/resume` loads the packs of a chat again, as the files are then. kestrel warns above about 3,000 tokens and refuses more than 12,000. It has no packs of its own: general advice does not make answers better, but facts that Qwen cannot know do.
