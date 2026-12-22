# Desktop control with computer-use-linux

`computer-use-linux` would let Qwen see and use desktop windows. It is **not installed**, and this repo does not install it. You install it by hand; the steps are in the project's own README. Check there which desktop and which permissions it needs, and that you have the right project, because it will be able to click and type as you.

## Rules for kestrel

- **Laptop mode only.** Never in VM or Tor mode.
- **Accessibility tree first.** Qwen reads windows as text through AT-SPI (the interface screen readers use), not as pictures. An app that offers no AT-SPI tree cannot be used well.
- **Only these tools:**

  | Looking | Changing something |
  |---|---|
  | `list_windows`, `focused_window`, `get_app_state` | `activate_window`, `click`, `set_value`, `perform_action`, `type_text`, `press_key` |

  Any other tool the program offers stays off.
- **Web text means asking first.** Once text from the web is in the chat, every changing action needs your confirmation, because a page could be behind it. Text inside windows can come from strangers too (mail, chats, browser).

## Pictures

kestrel cannot use a vision model yet: `KESTREL_VISION_URL` is a planned name and **not implemented**. If it is added, send only high-detail pictures or cropped regions, never low-detail thumbnails: small text gets lost and Qwen would click in the wrong place.
