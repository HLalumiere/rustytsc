# Plan archive: the app's settings catalog and connections directory (P1, P3)

Moved out of [PLAN.md](../PLAN.md) ("The app", §2 and §3) on 2026-12-17, as approved on 2026-12-08: both steps are done (P1 and P3). Code comments that cite "The app" §2 or §3 mean these sections.

## 2. Every connection option

### 2.1 One settings catalog, the source of truth
A new module `rdpfile::catalog` (pure Rust, unit-tested) with one entry per setting:

- id; `.rdp` key and type (`s`/`i`/`b`); mstsc's default; allowed values or range
- mstsc command-line switch, if any (`/f`, `/w:`, `/span` ...); GNU option, if any (`--tcp-only` ...)
- page and group in the editor; label; one-line help; "advanced" flag
- **trust class:** how an untrusted file may use it (applied, restricted to the consent answer, or dropped). Replaces the scattered rules in `trust.rs`.
- **inheritable** or per-connection (`full address` and the name are never inherited)
- widget hint: switch, choice, number, text, size, monitor picker, device list, folder list, file

The dialog, the editor, the session's command-line parser, `--check` and the docs are all driven by this one table. The current `launcher::model` is replaced by it.

### 2.2 What goes in it
1. **Every `.rdp` key mstsc and FreeRDP know.** These are the 99 keys in `rdpfile::keys::KNOWN_KEYS`, plus those FreeRDP's own parser reads that we don't list yet: `connect to console`, `disable ctrl+alt+del`, `enablesuperpan`, `superpanaccelerationfactor`, `enableworkspacereconnect`, `remoteapplicationguid`, `rdgiskdcproxy`, `disableclipboardredirection`, `disableprinterredirection`, plus the keys of cloud-brokered desktops, which get a page of their own or are listed as not supported, each decided.
2. **Every session option with no `.rdp` key** gets a namespaced key, `rustytsc <name>:t:value`, which mstsc ignores and rdpfile round-trips. These are: renderer, decoder, audio backend, audio latency, TCP only, statistics on start, location, accepted certificate fingerprints, window title, debug topics, log level, filter and file.
3. **FreeRDP settings with no `.rdp` key that users need,** each typed and validated, also as `rustytsc ...` keys. Candidates, to be confirmed against FreeRDP 3.33's settings list in step P1:
   - proxy (HTTP or SOCKS, with its own credentials)
   - gateway transport (HTTP, RPC, WebSocket, automatic)
   - TLS minimum version and security level
   - Kerberos realm, KDC and armor
   - keyboard layout, type, subtype and function keys; Unicode input mode
   - client name; time zone redirection
   - UDP and multitransport
   - GFX codec toggles (AVC444, AVC420, Progressive, RemoteFX, small cache)
   - frame acknowledge depth
   - connect, gateway and reconnect timeouts; reconnect interval

   **FreeRDP's raw `/option` lines stay forbidden** (rdpfile already strips them). Every option is a typed catalog entry, so trust rules apply to it.
4. A unit test keeps the table complete. It fails if a key in `KNOWN_KEYS`, in FreeRDP's `file.c` key list or in the session's `cli.rs` has no catalog entry and no recorded reason for leaving it out.

### 2.3 Easy to configure
- **Pages:** General, Display, Local Resources, Experience, Advanced (as mstsc), plus Gateway, RemoteApp, Security and sign-in, Devices, Network, Performance and codecs, and Diagnostics. Advanced entries are hidden behind a "Show advanced settings" switch.
- **Search across every setting** (by label, help text, `.rdp` key or switch), using libadwaita's preferences search.
- **Every row shows** its help text, the `.rdp` key and command-line switch on hover, a mark when it differs from the default (or from the group above), and a reset button.
- **Real pickers instead of text:**
  - monitors (the session's `/l` layout drawn as rectangles, for `selectedmonitors`);
  - drives (folders and "drives I connect later");
  - USB devices, cameras, audio input and output, smartcard readers and serial ports.

  They are filled by a new `rustytsc-session --list-devices=json`, so libusb, V4L2 and PulseAudio stay out of the GTK process.
- **"Show as .rdp"** opens a read-only view of the effective file, with where each line comes from.
- **The command line:** both binaries take every mstsc switch. `--set "key:t:value"` (already there) reaches any catalog key. The session's usage text and the docs' option table are generated from the catalog.

## 3. The encrypted connections directory

### 3.1 File format
One file, `$XDG_DATA_HOME/rustytsc/connections.rtd`, written atomically with mode 0600. The last 5 versions are kept as `connections.rtd.1` ... `.5`.

```
magic "RTSCDIR\0" | format version u16 | directory id (16 random bytes)
key slots (1..n), each: type | parameters | wrapped data key (AES-256-GCM, own nonce)
   type 1 keyring:  the wrapping key is 32 random bytes kept in the Secret Service
   type 2 password: the wrapping key is Argon2id(password, salt, m=64 MiB, t=3, p=1)
body: nonce | AES-256-GCM(data key, plaintext, AAD = the whole header)
```

- **One random 256-bit data key** encrypts the body. Each slot wraps that same key (as LUKS does), so adding or removing the password, or moving to another keyring, rewrites only the header.
- **The header is authenticated** as additional data, so a tampered slot or version fails to open instead of silently degrading.
- **The plaintext** is JSON (serde), versioned: a tree of nodes `{id (UUID), parent, order, kind: group|connection, name, icon, colour, notes, settings: {catalog id: value}, credentials: {server, gateway}}`. A setting missing from a node is inherited. Credentials are `{user, domain, password}` or "inherit". The root node holds the directory's defaults.
- **Opening** tries the keyring slot first, then asks for the password. A wrong password, a truncated or tampered file, or an unknown version shows an error and never panics. The previous good version stays on disk.
- **Saving** checks that the file hasn't changed on disk since it was read (hash). If it has, rustytsc offers to reload, keep its own version, or save a copy. This also covers a directory kept in a synced folder.

### 3.2 Keys, the keyring, and memory
- **The keyring item** is a libsecret entry with schema `io.github.hlalumiere.rustytsc.directory` and the directory id as its attribute. It reuses `keyring.rs`'s run-time loading of libsecret.
- **With no Secret Service** (no keyring daemon), creating a directory requires a password slot, and rustytsc says why.
- **Decrypted data lives only in the app process,** in `Zeroizing` buffers. An optional auto-lock after N idle minutes applies only when a password slot exists (with the keyring alone, locking would be cosmetic).
- **Handing over to a session:**
  - the effective settings, without the password, go in the 0600 runtime `.rdp` file, as now;
  - credentials go over the prompt socket as a new `promptproto` message, `Provide{credentials}`, before the connection starts (wiped buffers as now);
  - nothing secret goes on the command line or in the environment.

  If the server rejects them, the credentials question comes back to the app, and "Remember me" there saves into the directory.
- **Directory connections are trusted,** because the user wrote them. Importing an untrusted `.rdp` file shows the consent dialog once, at import, and the answer is applied to what gets stored.
- **Export** writes the directory, or a group, as a new `.rtd` with a password slot only. **Import** reads `.rtd`, `.rdp` and folders of `.rdp` files. Any connection can be saved as a plain `.rdp` file (without its password).
- **Command line:** `rustytsc --connect "Group/Subgroup/Name"` connects a directory entry (in the manager if it is open), and `--list` prints the tree, without secrets.

### 3.3 Inheritance
- **The effective value** of a setting is found by walking up the tree: the connection, then its groups, then the directory root, then mstsc's default from the catalog. Credentials resolve the same way, separately for the server and the gateway.
- **The editor shows** each row as "from Production / EU: rdgw.example.com" in grey, or as its own value with a reset button. Moving a connection to another group changes what it inherits, and rustytsc says so after a drag and drop.
- **Resolution is a pure function** (node path → map of settings), heavily unit-tested.
