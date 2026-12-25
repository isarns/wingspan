# Security policy

## Supported versions

The [latest release](https://github.com/isarns/wingspan/releases/latest) is the one that gets fixes.

## Report a problem

Please do not open a public issue. Use **Report a vulnerability** on the repository's [Security tab](https://github.com/isarns/wingspan/security), which reaches the maintainer privately.

Say what you did, what happened, and which version of wingspan and Windows you used. What matters most:

- a way to get wingspan to install an update that was not signed with the project's key;
- a way for another program to use wingspan to do something it could not do itself;
- anything private that wingspan writes to its log or sends over the network.

## How releases are protected

Every release is signed with [minisign](https://jedisct1.github.io/minisign/), and the public key is [`keys/release.pub`](keys/release.pub). wingspan checks that signature before it installs an update. [Check a download yourself](site/docs/updates.md#check-a-download-yourself).
