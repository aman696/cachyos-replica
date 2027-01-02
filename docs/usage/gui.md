# kestrel gui

The chat of `kestrel` in a browser page. It is the same program: same modes, slash commands, memory and questions before risky steps.

```
kestrel gui                  # opens directly in your browser (zen-browser/firefox/..., else xdg-open)
kestrel gui --no-open        # only prints the address
kestrel abl gui              # abliterated Qwen; also: kestrel dark gui, kestrel deep gui
kestrel gui --net tor        # every option of the screen works, except --plain
```

It starts Qwen like the screen does. While the model loads (about 35 s, the page says how far it is) you can write already: the message waits and is sent when the model is ready. Chats, notes and settings work too. Cancel stops the loading. End it with Quit kestrel in the menu, `/quit` or Ctrl-C in the terminal. Closing the tab does not end it: press Enter in the terminal for a new address, open it, and the chat is still there.

## The page

- **Click Menu at the top right, press Ctrl+K or type `/` in the empty input** for the menu: chats, where Qwen works, model, thinking, research, notes, dossiers, tasks, side panel, colours, status, quit. Type there to search everything, also old chats. Esc goes back.
- In the input card: where Qwen works, the model and the thinking (a click changes each), the paper clip for files, Send or Stop.
- **You can write on while Qwen works.** Enter puts the message into a queue of at most 5; they stand above the input and start one after the other. Click one to change it (it goes back into the input), or × to remove it. After Stop or an error nothing starts by itself: the waiting texts are put back into the input. Commands and pictures cannot wait.
- At the top: the button for the chats, the name of the chat, where Qwen works, the menu, light or dark (sun or moon). Dark is the default; the menu (Colours) can also follow the system.
- The chats stand at the left by date. In a window under 1200 px, or with too little room beside the side panel, the button at the top left opens them as a page instead. In a wide window it folds the column away and brings it back.
- VM modes: chats are not saved. **Save** under the last answer keeps that answer; the saved ones stand at the left and in the menu under Saved.
- Laptop mode has a green dot. The VM modes have an amber bar over the whole window, an amber border around the input and an amber mark at the top: `VM · Tor` for the dark web, else `VM · ephemeral`.
- The menu button shows what goes on: a blue dot that pulses while Qwen works, an amber ring when it needs your OK, a red dot after an error, a yellow dot when a task has a new result (the start page names them instead).
- The start page offers the last chat and new results of tasks, or examples.
- Code blocks have Copy and Preview in their top line. Copy under an answer, Edit at a question and Undo at a change appear when the mouse is over them, or with Tab.
- **Edit** at one of your questions (only while Qwen does nothing): change the text and press Enter or Save & send; Shift+Enter makes a new line, Esc cancels. That question and everything below it leave the chat, and the new one is answered. Files that were changed stay as they are: Undo is separate. Not for questions with an image from `/see`, or for older ones that are now a summary. Notes that Qwen saved or changed because of them are as before again (not for a chat from an earlier session).
- **Context left** stands below the input after the first answer, for example `Context 62 % left, compacted 2×`. At 0 % kestrel sums up the older part of the chat by itself. While Qwen works the number can fall fast, because what its tools bring counts too; with the answer that part goes again. VM modes show only how often the chat was compacted. A click shows the tokens and Sum up now. Right after that the number is missing until the next answer; a chat that you open again starts at 0 times, because its turns are loaded whole.
- **What is installed for kestrel** (menu: More) lists the optional parts and what of them is on. Only `kestrel setup` in a terminal changes it.
- **Speak** with the microphone button in the input card, or Alt+V; pause for ~1.4 s after speaking to auto-stop (or press Enter / click stop; Esc cancels). When voice is set up, the text goes into the input and is sent automatically (or queued while Qwen works). Say **"stop"** / **"cancel"** while Qwen works to stop it. During a permission prompt, Alt+V or the mic button inside the prompt lets you say **"no"** (always) or **"yes"** for routine prompts; risky actions (pay, delete, send, install, terminal, devtools, own/private files, schedules) still require confirming on screen. Needs whisper.cpp (`KESTREL_WHISPER_CLI`, `KESTREL_WHISPER_MODEL`) or a compatible CLI wrapper.
- **Skills and packs** (menu): turn skills on and off, load your own notes for a chat. See [skills and packs](skills.md).
- **Learning** (menu): what went wrong lately, your tests and the rules. A click on a test looks for a rule that helps. See [learning](learn.md).
- **Work towards a goal** (menu, or `/goal OBJECTIVE`): a line above the input shows the step and has Pause; a click on it opens all steps in the side panel. It turns yellow when Qwen needs you.
- **Ask for a checked answer** (menu, or `/sure QUESTION`): kestrel checks the answer with your tests, a second calculation or quotes, for up to 4 minutes. See [/sure](sure.md).
- **Terminals** that Qwen keeps open stand above the input. A click shows what they print. You can only read and stop them there.
- **Check my public footprint** (menu: More) opens a form, and kestrel asks once more before it searches. See the [README](../../README.md#checking-your-own-footprint).
- **Export Markdown** (menu: More) downloads the present chat as a `.md` file: questions, answers and one line per step. Lines that look like a password or key are left out. What Qwen is still working on is not in it. Only in laptop mode with all tools.
- **Delete a chat** with the bin beside it in the list, or the open one in the menu under More. **Keep the files** is chosen at first: only the chat goes, and you see where its files are. **Also delete the files** moves them to the trash of your desktop, but only files that Qwen wrote new in that chat and that nobody changed since. Files made by shell commands are not listed and stay. Code that was only shown in the chat goes with it: ask Qwen to save it first. If a shell command of Qwen moved or removed your own file and Qwen then wrote a new one with that name, the new one counts as made by Qwen. Do not delete a chat that a second kestrel has open: its next answer would write a part of it again.
- **Regenerate** under the last answer, or menu: More, Answer the last question again: the answer is removed and made again.

## The side panel

- Laptop mode: pages, SVG, pictures, PDFs, Markdown, CSV, audio and video that Qwen writes, and what it opens with `open_result`. Finished HTML and SVG open by themselves (in a narrow window not while you type), the rest gets a line with its name in the chat; click it.
- A text file that changes keeps up to 20 versions (files up to 1 MB).
- `/open` (menu: More, Open the last result again) opens the panel with what was shown last. A click on the name in the panel lists everything else; versions, copy, reload, Open in browser and full width are under the three dots.
- After a research in the VM: the text of the pages that the answer is based on, with the quotes that were used. Only text, never pictures, scripts or links, and nothing is loaded from the internet. It appears only if the result passed its check and, where kestrel asks, you said yes.
- `/clear`, `/resume` and a change between laptop mode and a VM mode empty the panel. Your files stay.

## Files

Drop files anywhere on the page, paste them, click the paper clip, or write `@path` as on the screen. Text and PDFs go along with the question. One picture alone is described at once; of several, or together with other files, Qwen looks at each itself. Folders cannot be dropped, and WebP, AVIF and HEIC pictures must be made into PNG or JPEG first. Uploads are copies in a private folder that is removed when kestrel ends: at most 20 MB each and 200 MB together, 10 files per question. Both need laptop mode with all tools.

## Safety

- Your choice of colours, the width of the panel and the folded column are kept in cookies of 127.0.0.1.
- The page is only on this machine (127.0.0.1). The address in the terminal works once and for 2 minutes; Enter in the terminal prints a new one. **Whoever opens it first controls kestrel, and in laptop mode that is your laptop.** Do not share it.
- The browser is opened through a small private file, because other programs can see the arguments of `xdg-open`.
- **Open in Tor** (VM modes) shows a page in the real Tor Browser, which runs in a throwaway VM of its own. Pictures and scripts are off until you switch them on, and nothing filters pictures. Qwen does not see it, nothing is saved, and the VM is deleted when you close the window. It needs about 3.7 GB of free memory. The browser does not update itself: `vm/USAGE.md`, Tor window.
- The Tor window shows its connection: Connecting…, Live or Disconnected, then with a Reconnect button. A blue ring marks the screen while your keys go there. One Esc goes to the page in the Tor Browser; Esc twice, or a click outside, brings the keyboard back to kestrel.
- A page that Qwen wrote can still send what it can read itself to the internet over WebRTC in Firefox and its relatives. It cannot read the chat or your other files.
- Previews run in a sandbox at a second address and cannot reach the chat.
- Addresses in answers of the VM modes are not links: a click would open them in your normal browser, with your real IP address.
- A yes in the first 0.7 seconds of a question does not count, and an old tab cannot answer a newer question.

## Problems

| What you see | Reason |
|---|---|
| No browser opens | `xdg-open` is missing or failed: open the printed address yourself |
| "This page has no key" | The address was used before, is older than 2 minutes, or kestrel was started again: press Enter in the terminal for a new one |
| "kestrel has stopped" | It was ended: start `kestrel gui` again |
| "Qwen is still working" | Commands, pictures and a new chat cannot wait in the queue: wait, or stop it |
