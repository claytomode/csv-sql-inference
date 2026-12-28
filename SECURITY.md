# Security policy

## Supported versions

Security fixes go into a new release of the latest version. Older versions are not patched.

## Reporting a vulnerability

Please don't open a public issue. Use GitHub's private
[vulnerability report form](https://github.com/claytomode/csv-sql-inference/security/advisories/new)
and include:

- the version, and whether you used the command-line tool, the Python package or the Rust library;
- a small input that reproduces the problem;
- what an attacker could do with it.

This is a volunteer project, so there is no guaranteed response time, but reports are taken
seriously. You will be credited in the advisory unless you prefer not to be.

## What counts

CSV files are treated as untrusted input. Examples of vulnerabilities:

- a header or table name that escapes its quoting in the generated SQL or Python code;
- a small input that causes a crash, a hang or runaway memory use;
- a problem in the release pipeline or the published packages.

A wrongly inferred type is an ordinary bug: please
[open an issue](https://github.com/claytomode/csv-sql-inference/issues/new/choose).
