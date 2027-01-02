# Security

rustytsc handles credentials, certificates and connection files from other people, and
its code is written with an AI model (see the README), so security reports are
especially welcome.

## Supported versions

Security fixes go into a new release of the latest version; older releases get none. Since
1.0.0 (2026-12-21) versions follow semantic versioning, so moving to the latest 1.x
release changes nothing you rely on.

## Reporting a vulnerability

Please report it **privately**, not in an issue or discussion: use **Report a
vulnerability** on the repository's [Security tab](https://github.com/HLalumiere/rustytsc/security).
Include the version (`rustytsc-session --version`), what an attacker needs (a crafted
`.rdp` file, a malicious server, a local user, ...), and steps or a proof of concept if
you have one.

You'll get an answer within a week. Once it is fixed, the advisory is published with the
release that fixes it, and you are credited unless you'd rather not be.

A problem in FreeRDP itself goes to FreeRDP's own
[security policy](https://github.com/FreeRDP/FreeRDP/security/policy); tell us too if it
affects rustytsc.

## What rustytsc already does

- **Untrusted files:**
  - an `.rdp` file rustytsc didn't save asks before it connects;
  - its redirections stay off unless you allow them;
  - settings that could weaken security or touch local files are dropped.
- **RemoteApp programs that share a session:** only the app asks a session to start another
  program, over a socket it made with that session, which nothing else can open; and only for
  a connection you started, after its file's own question. The settings of the two are compared
  first, as they apply: a program never gets a redirection its own file wasn't allowed. Nothing
  the remote computer sends can start one.
- **SSH tunnels** (RDP, VNC and SPICE): made by your system's `ssh`, so its checks of keys and known
  computers hold. The ports are sockets that only your user can open. A connection file from
  someone else can't name an SSH computer, nor turn on the helper that runs a script there
  ([what it does](docs/SSH-HELPER.md)).
- **Files from Proxmox and virt-viewer** (`.vv`): a password in one is used once and never kept,
  and a file that says it is for one connection is deleted after use. A file that names its own
  certificate authority, proxy or certificate name says so in the question before it connects,
  and gets no saved password.
- **Proxmox's consoles:** they go through Proxmox's HTTPS, and a certificate nothing vouches for
  is asked about before a password is typed or sent. The session keeps the sign-in's ticket,
  which Proxmox ends after two hours, to bring a broken connection back; not the password, nor
  an API token's secret. A connection file from someone else says which machine it is to in the
  question before it connects.
- **Saved passwords:**
  - they go in the desktop keyring (the Flatpak's, where the desktop has the Secret portal,
    as GNOME and KDE do, in an encrypted file of its own whose key is in the keyring);
  - a running session keeps none: the one it signed in with is held in the keyring's
    memory until the session ends, for it to sign in again if its connection breaks.
    The one exception: a password you asked to have remembered waits in the session's
    memory until the remote computer confirms that it was right, for two minutes at most
    once connected, and is dropped if it doesn't;
  - one goes to a VNC or SPICE server over a connection that isn't encrypted, or whose server
    doesn't show who it is, only once you have accepted that for this server. Having a
    password remembered doesn't accept it;
  - if a server redirects a running session to another computer, that computer gets
    nothing unasked: saved ones aren't looked up for it, and when it needs a sign-in, you
    are asked, and the question names both computers. A redirection while the connection
    is still being set up is followed with what the first computer was given, without
    asking (server farms work that way);
  - a gateway's saved password, which the computer behind it gets too unless the file
    says otherwise, isn't used unasked for a file from someone else: the question names
    both;
  - the connections directory is encrypted (AES-256-GCM). It can lock itself when left
    alone, but not while it has changes that couldn't be saved. One from someone else
    never sets a gateway, a port or a program for your own connections;
  - one saved in the directory is used for a connection that isn't encrypted, or with a
    server that doesn't show who it is, only after you are told so and agree (once for
    each server, if you then choose not to be asked again).
- **Certificates:** they are checked against a trust store you answer once or always;
  `/public` saves nothing. A VNC server known by its certificate or key that later
  shows neither is asked about, with a warning.
- **Signed `.rdp` files:** they are checked as mstsc checks them. One set to another
  protocol than RDP doesn't count as signed.
- **The audit:** a security review of the code (2026-12-02) and its findings are in
  [docs/archive/STATUS-REVIEWS.md](docs/archive/STATUS-REVIEWS.md#full-security-audit-2026-12-02).
