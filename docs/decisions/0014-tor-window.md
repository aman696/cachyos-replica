# 0014: Tor window: the real Tor Browser in a throwaway VM, seen as pixels

**Context.** Research in the VM gives text only. The owner wants to see some onion pages as they are, in the side panel of `kestrel gui`, and approved Tor Browser and display packages from the Arch mirrors for it (2026-12-24).

**Decision.**
- **A normal cachy session** (`bin/cachy-tor`, `vm/cachy_tor.py`): `network = "tor"`, no model, no imports, one VM at a time. Its files are only in `$XDG_RUNTIME_DIR`, so nothing reaches a disk.
- **The screen leaves as RFB** from Xvnc through the existing `serve` port. Clipboard is off in Xvnc in both directions. No password: the socket is mode 0600 and in a private folder.
- **`tool_profile = "tor-window"`** in the launcher takes things away and adds nothing: no exports, no history, no connection log, no kept console log, stop = kill. The manifest check refuses it with other networks, a model, disks, services or imports.
- **Way out:** Tor Browser → SOCKS5 front in the guest → cachy's proxy → host filter → Tor. Names stay unresolved. The browser runs with `TOR_PROVIDER=none`, so without its own tor and connection assistant.
- **Circuits:** the front passes a hash of the SOCKS login (site and nonce) as an optional tag in `OPEN`. The filter adds it to its key per host. A tag can only make circuits narrower, and old guests work as before.
- **Settings:** a new profile for each browser start; only the security level, pictures, downloads, start page and the language hint are set. Nothing of the fingerprint protection is changed. The window is maximized; letterboxing keeps the page at one of Tor Browser's sizes.
- **Browser sandbox:** programs in a chroot get no user namespaces, so the guest script moves to a mount namespace of its own first. If that fails, the browser is not started.
- **Clean-up:** a helper process waits for the end of the main program, also by SIGKILL, and deletes the VM. If both are killed, the next start does it, only for names like `torwin-0123abcd`.
- **Image:** `vm/images/build_tor_image.py` takes signed packages with a keyring of its own, runs nothing of them on the host, and makes caches in an offline cachy VM. They come back over the framed export, and only known paths are taken.

**Evidence.** `vm/test_tor_window.py`, new checks in `net/test_net.py`, and the live test `scripts/test-tor-window.py`.

**Limits.**
- A hole in Tor Browser gives an attacker this VM, with nothing of the owner in it, until it is closed. The pixels are untrusted for the client that draws them.
- Nothing filters pictures. Sites can see that pictures or scripts are off.
- The browser does not update itself: old images must be rebuilt by hand.
- The host's Tor service is used, so bridges and onion passwords of Tor Browser do not work.
- The VM's memory can be read by the owner's other programs, as with every cachy session.
- Host swap is not used for the VM, but it could hold small parts of the helper programs, including an address.

**Alternatives rejected.** Tor Browser on the laptop (the pages would reach the laptop); QEMU's own VNC and a graphics card (a larger change of the launcher); remote control of the browser with Marionette (sites can see it).
