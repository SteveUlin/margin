{
  description = "margin — live boards beside the chat, on our own terminal toolkit (vellum)";

  # Pinned in flake.lock. rust-overlay supplies a stable toolchain with the
  # wasm32-wasip1 target, so a later Zellij plugin crate builds from the same
  # shell (nixpkgs' rustc has no wasm target).
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The render harness (tools/shot) draws in the real Ghostty. Pinned to the rev luna's
    # system flake (~/nixos/flake.lock) held on 2026-12-15, with ghostty's own nixpkgs (no
    # `follows`), so the store path is the one that flake already built: no local zig build.
    # Move the rev when sulin's terminal moves; golden images are only valid for one rev.
    ghostty.url = "github:ghostty-org/ghostty/c390e717dcda5a6ea85895c5bb3de9b768de85f2";
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay, ghostty, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; overlays = [ rust-overlay.overlays.default ]; };
        rust = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" "rustfmt" ];
          targets = [ "wasm32-wasip1" ];
        };
      in {
        # devShells.default — `use flake` in .envrc. Runtime tools margin
        # shells out to sit here too: difftastic renders diff blocks, jq for
        # the skill's examples, python+pyte renders a captured client stream
        # to text (we can't see the screen); graphviz + librsvg build the
        # diagrams (tests/e2e/tools/*.dot). Pillow and JetBrainsMono Nerd
        # Font draw the mockups cell by cell (tests/e2e/tools/termshot.py), so Nerd
        # Font icons show exactly as Ghostty would draw them; MARGIN_FONT_DIR
        # tells termshot where the font files live.
        devShells.default = pkgs.mkShell {
          packages = [
            rust
            pkgs.difftastic
            pkgs.jq
            (pkgs.python3.withPackages (ps: [ ps.pyte ps.pillow ]))
            pkgs.graphviz
            pkgs.librsvg
          ];
          MARGIN_FONT_DIR = "${pkgs.nerd-fonts.jetbrains-mono}/share/fonts/truetype/NerdFonts/JetBrainsMono";

          # tools/shot: the headless render harness. Its tools stay off the shell's PATH (the
          # script prepends MARGIN_SHOT_PATH itself), so a dev shell never shadows the sway or
          # the zellij sulin runs. Zellij is deliberately absent: the harness uses the one on
          # PATH, the build his sessions run. MARGIN_SHOT_FONTCONFIG lists the only fonts
          # Ghostty may load besides its built-ins: the family his config names, and the emoji
          # and CJK faces luna's system has. MARGIN_SHOT_EGL points glvnd at Mesa so the
          # software rasterizer (llvmpipe) draws, never the GPU that drives the wall kiosk.
          MARGIN_SHOT_PATH = pkgs.lib.makeBinPath [
            pkgs.sway
            pkgs.grim
            pkgs.wtype
            # wl-paste: the `clip:` step reads the private compositor's clipboard, which is
            # where an OSC 52 the terminal accepted ends up
            pkgs.wl-clipboard
            ghostty.packages.${system}.default
          ];
          # written out whole, not makeFontsConf: that one also reads ~/.local/share/fonts and
          # the profiles' fonts, and luna's stray icon fonts then answer for private-use glyphs
          MARGIN_SHOT_FONTCONFIG = pkgs.writeText "margin-shot-fonts.conf" ''
            <?xml version="1.0"?>
            <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
            <fontconfig>
              <dir>${pkgs.nerd-fonts.victor-mono}/share/fonts</dir>
              <dir>${pkgs.noto-fonts-color-emoji}/share/fonts</dir>
              <dir>${pkgs.noto-fonts-cjk-sans}/share/fonts</dir>
              <cachedir prefix="xdg">fontconfig</cachedir>
            </fontconfig>
          '';
          MARGIN_SHOT_EGL = "${pkgs.mesa}/share/glvnd/egl_vendor.d";
        };

        # packages.default: the margin binary. `margin diff` shells out to difftastic.
        # Its store path and the demo assets' are compiled in (MARGIN_*_BUILTIN, read
        # with option_env! in diffblock.rs and demo.rs), because `margin pin` copies the
        # bare binary out from behind the wrapper and the wrapper's PATH and
        # MARGIN_ASSETS do not follow it. The wrapper stays for jq and jj.
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "margin";
          version = "0.1.0";
          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter = path: type: !(pkgs.lib.hasInfix "/target" path);
          };
          cargoLock.lockFile = ./Cargo.lock;
          # `margin --version` (build.rs): the sandbox has no repository to ask
          MARGIN_BUILD_REV = self.shortRev or self.dirtyShortRev or "unknown";
          nativeBuildInputs = [ pkgs.makeWrapper ];
          MARGIN_DIFFT_BUILTIN = "${pkgs.difftastic}/bin/difft";
          MARGIN_ASSETS_BUILTIN = "${placeholder "out"}/share/margin/assets/demo";
          # `margin pin` copies the provider scripts from here to <home>/share (pin.rs share_source)
          MARGIN_SHARE_BUILTIN = "${placeholder "out"}/share/margin";
          # the demo finds its assets next to the source tree; point it at the installed copy
          postInstall = ''
            mkdir -p $out/share/margin
            cp -r assets zellij skill hooks providers $out/share/margin/
            wrapProgram $out/bin/margin \
              --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.difftastic ]} --suffix PATH : ${pkgs.lib.makeBinPath [ pkgs.jq pkgs.jujutsu ]} \
              --set-default MARGIN_ASSETS $out/share/margin/assets/demo
          '';
          meta.mainProgram = "margin";
        };
      });
}
