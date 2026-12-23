# kestrel gui

The chat of `kestrel` in a browser page. It is the same program: same modes, slash commands, memory and questions before risky steps.

```
kestrel gui                  # opens your browser
kestrel gui --no-open        # only prints the address
kestrel abl gui              # abliterated Qwen; also: kestrel dark gui, kestrel deep gui
kestrel gui --net tor        # every option of the screen works, except --plain
```

It starts Qwen like the screen does. End it with Quit kestrel in the menu, `/quit` or Ctrl-C in the terminal. Closing the tab does not end it: press Enter in the terminal for a new address, open it, and the chat is still there.

## The page

- You write on the line. **Click the bird, press Ctrl+K or type `/` on the empty line** for the menu: chats, where Qwen works, model, thinking, research, notes, dossiers, tasks, side panel, colours, status, quit. Type there to search everything, also old chats. Esc goes back.
- Below the line: where Qwen works (a click changes it), **Chats** (by date, with a search) and `+` for files.
- A light or cool blue page with a plain line is laptop mode. A warm dark page with a barred line is a VM mode.
- The bird hovers while Qwen works, leans forward when it needs your OK, and has ruffled feathers after an error. A yellow dot means that a task has a new result.
- Copy, Preview and Undo appear when the mouse is over an answer, a code block or a change, or with Tab.

## The side panel

- Laptop mode: pages, SVG, pictures, PDFs, Markdown, CSV, audio and video that Qwen writes, and what it opens with `open_result`. Finished HTML and SVG open by themselves (in a narrow window not while you type), the rest gets a line with its name in the chat; click it.
- A text file that changes keeps up to 20 versions (files up to 1 MB).
- `/open` (menu: More, Open the last result again) opens the panel with what was shown last. A click on the name in the panel lists everything else; versions, copy, reload, Open in browser and full width are under the three dots.
- After a research in the VM: the text of the pages that the answer is based on, with the quotes that were used. Only text, never pictures, scripts or links, and nothing is loaded from the internet. It appears only if the result passed its check and, where kestrel asks, you said yes.
- `/clear`, `/resume` and a change between laptop mode and a VM mode empty the panel. Your files stay.

## Files

Attach files with `@path` as on the screen, or put them into the page. Uploads are copies in a private folder that is removed when kestrel ends: at most 20 MB each and 200 MB together, one picture per question. Both need laptop mode with all tools.

## Safety

- The page is only on this machine (127.0.0.1). The address in the terminal works once and for 2 minutes; Enter in the terminal prints a new one. **Whoever opens it first controls kestrel, and in laptop mode that is your laptop.** Do not share it.
- The browser is opened through a small private file, because other programs can see the arguments of `xdg-open`.
- **Open in Tor** (VM modes) shows a page in the real Tor Browser, which runs in a throwaway VM of its own. Pictures and scripts are off until you switch them on, and nothing filters pictures. Qwen does not see it, nothing is saved, and the VM is deleted when you close the window. It needs about 3.7 GB of free memory. The browser does not update itself: `vm/USAGE.md`, Tor window.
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
| "Qwen is still working" | One question at a time: wait, or stop it |
