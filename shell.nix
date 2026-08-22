{ pkgs ? import <nixpkgs> { } }:

pkgs.mkShell {
  packages = with pkgs; [
    # Rust development
    cargo
    clippy
    rust-analyzer
    rustc
    rustfmt

    # Testing and dependency auditing
    cargo-audit
    cargo-nextest

    # DDC/I2C development and diagnostics
    ddcutil
    i2c-tools
    pkg-config
    udev

    # Nix development
    deadnix
    nil
    nixfmt
    statix
  ];

  RUST_BACKTRACE = "1";
}
