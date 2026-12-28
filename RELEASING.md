# Releasing

For maintainers.

1. Update `version` under `[workspace.package]` in `Cargo.toml` (the Rust crate and the Python
   package share it), run `cargo check` so `Cargo.lock` follows, and move the changelog entries
   under a dated heading for that version (for example `## [0.5.0] - 2027-01-15`), updating the
   links at the bottom. Merge that to `main` through a pull request.
2. Tag the release commit and push the tag:
   ```bash
   git tag v0.5.0 && git push origin v0.5.0
   ```
3. The release workflow checks that the tag matches `Cargo.toml`, builds binaries for every
   platform, creates a GitHub Release using the changelog section as release notes, publishes to
   crates.io, and builds and publishes Python wheels and a source distribution to PyPI.

Release archives get signed build provenance, which anyone can check with
`gh attestation verify <file> --repo claytomode/csv-sql-inference`.

## One-time setup

Publishing uses trusted publishing, so no API token is stored in the repository.

For [crates.io](https://crates.io/docs/trusted-publishing):

1. Publish the first version by hand with `cargo publish`, since trusted publishing can only be
   enabled for a crate that already exists.
2. On crates.io, open the crate's **Settings → Trusted Publishing** and add this repository with
   workflow `release.yml` and environment `crates-io`.
3. In the GitHub repository settings, create an environment named `crates-io` (optionally requiring
   your approval before each publish).

For [PyPI](https://docs.pypi.org/trusted-publishers/):

1. On PyPI, go to **Your projects → Publishing → Add a new pending publisher** and enter project
   name `csv-sql-inference`, owner `claytomode`, repository `csv-sql-inference`, workflow
   `release.yml` and environment `pypi`. A pending publisher lets the first release create the
   project, so no manual upload is needed.
2. In the GitHub repository settings, create an environment named `pypi`.
