# Security

Parley listens to a microphone, keeps a record of what was said, and starts `claude` and
`curl` on your behalf. A flaw in any of that is worth reporting privately.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting:
https://github.com/Danrozen87/parley/security/advisories/new

Please do not open a public issue for it. If that page says private reporting is not
switched on, open an issue that asks for a private way to report, without any details.

Say what an attacker could do, on which platform and Parley version (`parley version`), and
how to reproduce it. Leave your API keys and anything you said out of the report:
`parley doctor --report` writes a file without keys or words, if one helps.

A confirmed problem is fixed in a new release, and the advisory is published with it, with
credit if you want it.

## Supported versions

Only the latest release gets fixes.

## In scope

- What you said, or your keys, reaching a log, a file other than the session record, a
  command line or a network service the README does not name.
- A way for someone other than you to make Parley act: through its files, the `parley://`
  links of the control strip, or the hooks.
- The installers (`install.sh`, `install.ps1`) doing more than they say.

What the README already describes as a limit is not a vulnerability: speech recognition
mishears, and anyone in the room who says "Claude, ..." while it works is heard.
