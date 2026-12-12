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
          terraform = pkgs.stdenvNoCC.mkDerivation rec {
            pname = "terraform";
            version = "1.17.2";
            src = pkgs.fetchurl {
              url = "https://releases.hashicorp.com/terraform/${version}/terraform_${version}_${if linux then "linux_amd64" else "darwin_arm64"}.zip";
              sha256 = if linux then "e6f16b2f0b137ee5729caa8c4e79a3bae4ee261acd198a1fcfa8584a6296605b"
                       else "da0c7ef278a911347862758e7573a5907365e66485c2637cf5c217c5e227992e";
            };
            nativeBuildInputs = [ pkgs.unzip ];
            sourceRoot = ".";
            installPhase = "install -Dm555 terraform $out/bin/terraform";
          };
          musl = pkgs.pkgsMusl.stdenv.cc;
          shell = pkgs.mkShell ({
            packages = with pkgs; [ rust sisakulint terraform git gh file ] ++ pkgs.lib.optional linux binutils;
          } // pkgs.lib.optionalAttrs linux {
            CC_x86_64_unknown_linux_musl = "${musl}/bin/cc";
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = "${musl}/bin/cc";
          } // pkgs.lib.optionalAttrs (!linux) {
            SDKROOT = "${pkgs.apple-sdk.sdkroot}";
          });
          check = pkgs.runCommand "treewitness-toolchain-check" { nativeBuildInputs = [ rust terraform sisakulint ]; } ''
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
