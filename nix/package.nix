# One derivation per binary: `crate` is "snip" (the CLI and TUI) or
# "snip-server" (the sync relay). Both build from the same workspace.
{
  lib,
  stdenv,
  rustPlatform,
  installShellFiles,
  pkg-config,
  sqlite,
  crate,
}:
let
  workspace = (lib.importTOML ../Cargo.toml).workspace.package;
  client = crate == "snip";
in
rustPlatform.buildRustPackage {
  pname = crate;
  inherit (workspace) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../rustfmt.toml
      ../crates
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  cargoBuildFlags = [
    "--package"
    crate
  ];
  # The rules live in snip-core, so its tests run with either binary.
  cargoTestFlags = [
    "--package"
    crate
    "--package"
    "snip-core"
  ];

  # nixpkgs builds Rust against its own SQLite (LIBSQLITE3_SYS_USE_PKG_CONFIG
  # in the cargo hook); outside Nix the crate bundles one.
  nativeBuildInputs = [ pkg-config ] ++ lib.optional client installShellFiles;
  buildInputs = [ sqlite ];

  # The scripts call back into `snip`, which is how entry names complete.
  postInstall = lib.optionalString (client && stdenv.buildPlatform.canExecute stdenv.hostPlatform) ''
    installShellCompletion --cmd snip \
      --bash <($out/bin/snip completions bash) \
      --fish <($out/bin/snip completions fish) \
      --zsh <($out/bin/snip completions zsh)
  '';

  meta = {
    description =
      if client then
        "Personal activity timer: one binary that is a CLI and a TUI, with no background process"
      else
        "Single-user sync relay for the snip activity timer";
    homepage = workspace.repository;
    license = lib.licenses.mit;
    mainProgram = crate;
    platforms = lib.platforms.linux;
  };
}
