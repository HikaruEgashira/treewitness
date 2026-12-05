{
  description = "Treewitness development and release toolchain";
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay.url = "github:oxalica/rust-overlay";
    rust-overlay.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { self, nixpkgs, rust-overlay }:
    let
      forHosts = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-darwin" ];
      environments = forHosts (system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ rust-overlay.overlays.default ];
            config.allowUnfreePredicate = p: nixpkgs.lib.getName p == "terraform";
          };
          linux = pkgs.stdenv.hostPlatform.isLinux;
          targets = if linux then [ "x86_64-unknown-linux-musl" ]
                    else [ "aarch64-apple-darwin" "x86_64-apple-darwin" ];
          rust = (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml).override {
            inherit targets;
            extensions = [ "rustfmt" "clippy" ];
          };
          sisakulint = pkgs.stdenvNoCC.mkDerivation rec {
            pname = "sisakulint";
            version = "0.4.1";
            src = pkgs.fetchurl {
              url = "https://github.com/gh-intel/sisakulint/releases/download/v${version}/sisakulint_${version}_${if linux then "linux_amd64" else "darwin_arm64"}.tar.gz";
              hash = if linux then "sha256-5fDWql1GM5QeDR/K1VlabEDaCfsMjXtbH9b0rEKhEqY="
                     else "sha256-FBA48ouvY/GBYl47OvLnggWUmu0bFB5kp/TOZfktVgc=";
            };
            sourceRoot = ".";
            installPhase = "install -Dm555 sisakulint $out/bin/sisakulint";
          };
          musl = pkgs.pkgsMusl.stdenv.cc;
          shell = pkgs.mkShell ({
            packages = with pkgs; [ rust sisakulint terraform git gh jq zip unzip file binutils coreutils ];
          } // pkgs.lib.optionalAttrs linux {
            CC_x86_64_unknown_linux_musl = "${musl}/bin/cc";
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = "${musl}/bin/cc";
          } // pkgs.lib.optionalAttrs (!linux) {
            SDKROOT = "${pkgs.apple-sdk.sdkroot}";
          });
          check = pkgs.runCommand "treewitness-toolchain-check" { nativeBuildInputs = [ rust pkgs.terraform sisakulint ]; } ''
            rustc --version
            cargo --version
            terraform version
            for target in ${builtins.concatStringsSep " " targets}; do
              test -d "$(rustc --target "$target" --print target-libdir)"
            done
            touch "$out"
          '';
        in { inherit shell check; });
    in {
      devShells = forHosts (system: { default = environments.${system}.shell; });
      checks = forHosts (system: { toolchain = environments.${system}.check; });
    };
}
