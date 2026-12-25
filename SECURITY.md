# Security

Only the latest release gets fixes.

Please do not open a public issue for a security report. Use
[private vulnerability reporting](https://github.com/colangelo/rtop/security/advisories/new), with the version
(`rtop --version`), your system, and the steps to reproduce it.

## What rtop does and does not do

- It reads what the system says about the CPU, GPU, memory, disks, network interfaces and processes, and draws it.
- It opens no network connection, sends nothing anywhere and has no dependencies besides Rust's standard library.
- It writes only its own config (`~/.config/rtop`, or the file given with `-c`).
- It sends signals and changes nice values only when you ask for it in the process box, with your own rights.

## Checking a download

Each release lists the SHA-256 of its files in `SHA256SUMS`: `shasum -a 256 -c SHA256SUMS`.
