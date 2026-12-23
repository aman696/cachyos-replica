# kestrel gui

The chat of `kestrel` in a browser page. It is the same program: same modes, slash commands, memory and questions before risky steps.

```
kestrel gui                  # opens your browser
kestrel gui --no-open        # only prints the address
kestrel gui --net tor        # every option of the screen works, except --plain
```

It starts Qwen like the screen does. End it with `/quit`, the button in the page or Ctrl-C in the terminal. Closing the tab does not end it: open the printed address again and the chat is still there.

## The side panel

- Laptop mode: pages, SVG, pictures, PDFs, Markdown, CSV, audio and video that Qwen writes, and what it opens with `open_result`. Finished HTML and SVG open by themselves, the rest gets a card in the chat.
- A text file that changes keeps up to 20 versions (files up to 1 MB).
- `/open` opens the panel again with what was shown last.
- After a research in the VM: the text of the pages that the answer is based on, with the quotes that were used. Only text, never pictures, scripts or links, and nothing is loaded from the internet. It appears only if the result passed its check and, where kestrel asks, you said yes.
- `/clear`, `/resume` and a change between laptop mode and a VM mode empty the panel. Your files stay.

## Files

Attach files with `@path` as on the screen, or put them into the page. Uploads are copies in a private folder that is removed when kestrel ends: at most 200 MB together. Both need laptop mode with all tools.

## Safety

- The page is only on this machine (127.0.0.1). The address in the terminal holds a key that is new at every start. **Whoever has it controls kestrel, and in laptop mode that is your laptop.** Do not share it.
- The browser is opened with a code that works once, because other programs can see the address there.
- Previews run in a sandbox at a second address and cannot reach the chat.
- Addresses in answers of the VM modes are not links: a click would open them in your normal browser, with your real IP address.
- A yes in the first 0.7 seconds of a question does not count, and an old tab cannot answer a newer question.

## Problems

| What you see | Reason |
|---|---|
| No browser opens | `xdg-open` is missing or failed: open the printed address yourself |
| "the key is missing or wrong" | kestrel was started again: use the new address |
| "Qwen is still working" | One question at a time: wait, or stop it |
