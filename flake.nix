{
  description = "Foundry Circle: typed Foundry VTT broker and Dioxus operator console";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-parts = {
      url = "github:hercules-ci/flake-parts";
      inputs.nixpkgs-lib.follows = "nixpkgs";
    };
    harbor-rs = {
      url = "github:caniko/harbor-rs/d43ae828e6c33744f744b1d84df8e632c6cee4a9";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.flake-parts.follows = "flake-parts";
      inputs.rust-overlay.follows = "rust-overlay";
    };
    harbor-rs-bundle = {
      url = "github:caniko/harbor-rs/d43ae828e6c33744f744b1d84df8e632c6cee4a9?dir=bundle";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.harbor-rs.follows = "harbor-rs";
    };
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.follows = "harbor-rs/crane";

    # Consumed by the service-stack module in a later phase. Keeping these as
    # first-class inputs makes the provenance and package boundaries explicit.
    nix-foundryvtt = {
      url = "github:nix-foundryvtt/nix-foundryvtt";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nix-provenance = {
      url = "github:caniko/nix-provenance";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.harbor-rs.follows = "harbor-rs";
      inputs.plinth.follows = "plinth";
    };

    # Shared mdBook + plinth-project documentation plumbing (mkDocs,
    # mkDocsSite): the same library other Harbor consumers use, so the docs
    # build, site merge and CI/domain checks stay in one place.
    harbor-projects = {
      url = "github:caniko/harbor-projects/3c1a1f67e4e62e054f16b569a1c1b46d995378b7";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    # Static landing page generator for vtt.tartanoglu.com. plinth rev-pins
    # its own nixpkgs and asserts the dioxus-cli version against it.
    plinth = {
      url = "github:caniko/plinth/189572e2740296244ac5ebd2f6a6d3ed0c767cf0";
      inputs.flake-parts.follows = "flake-parts";
      inputs.harbor-rs.follows = "harbor-rs";
    };

    # Blackbox dark web palette for the landing page; the lobby console reads
    # the same palette from the theme-broker crate.
    nix-theme-broker = {
      url = "github:caniko/nix-theme-broker/ce338f8e43e8deb30358ca4a17199c35cfea9339";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.flake-parts.follows = "flake-parts";
    };
  };

  outputs = inputs @ {
    self,
    nixpkgs,
    flake-parts,
    harbor-rs,
    harbor-rs-bundle,
    rust-overlay,
    nix-foundryvtt,
    harbor-projects,
    plinth,
    nix-theme-broker,
    ...
  }: let
    rs-harbor = harbor-rs;
    mkSystem = {
      system,
      extraInputs ? {},
    }: let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [(import rust-overlay)];
      };
      toolchain = rs-harbor.lib.mkToolchain {
        inherit pkgs;
        toolchainProfile = "nightly";
        extensions = ["rustfmt" "clippy" "rust-src"];
      };
      wasmToolchain = rs-harbor.lib.mkWasmToolchain {inherit pkgs;};
      # Dioxus 0.8 needs a matching dx and wasm-bindgen CLI; nixpkgs has
      # neither, so both are built from crates.io (see nix/dioxus-pins.nix).
      dioxusPins = import ./nix/dioxus-pins.nix {inherit pkgs;};
      # harbor-rs ships native packages for the Linux systems it builds on;
      # other systems fall back to nixpkgs' sccache.
      sccachePackage = pkgs.lib.attrByPath ["packages" system "sccache"] pkgs.sccache rs-harbor;
      buildCache = rs-harbor.lib.mkBuildCachePolicy {
        inherit pkgs sccachePackage;
        buildPackageSet = pkgs.buildPackages;
        # Use Atlas' shared Redis/Valkey transport; /tmp is private to each
        # Nix sandbox and prevents cross-project compiler hits.
        cacheRoot = null;
        # Hosted CI has no Atlas transport; use a private per-build cache there.
        ephemeralFallback = true;
        namespaceScope = "canix-rust";
        namespaceGeneration = 5;
      };
      cacheRust = package: buildCache.withRustCache {inherit package;};
      cacheDioxus = package: buildCache.withDioxusCache {inherit package;};
      # What a wry/webkitgtk window needs on Linux. `dbus` is for libdbus-sys
      # at build time; `glib-networking` supplies the runtime TLS backends.
      # Other platforms get their own wiring with the release bundle.
      desktopBuildInputs =
        if pkgs.stdenv.hostPlatform.isLinux
        then
          with pkgs; [
            dbus
            glib-networking
            gtk3
            libsoup_3
            openssl
            webkitgtk_4_1
          ]
        else [];
      desktopNativeBuildInputs =
        if pkgs.stdenv.hostPlatform.isLinux
        then [pkgs.pkg-config]
        else [];
      # cleanCargoSource keeps only Rust and Cargo files; the broker embeds
      # its SQL migrations at compile time with `sqlx::migrate!`.
      src = pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = pkgs.lib.fileset.unions [
          (toolchain.craneLib.fileset.commonCargoSources ./.)
          ./crates/foundry-circle/Dioxus.toml
          ./crates/foundry-circle/console
          ./crates/foundry-circle/migrations
          # Unit tests `include_str!` the transcribed catalog fixtures.
          ./crates/foundry-circle/tests/fixtures
        ];
      };
      foundryVersion = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
      commonArgs = {
        inherit src;
        pname = "foundry-circle";
        version = foundryVersion;
        strictDeps = true;
      };
      # The shared artifact set is the headless one: the desktop window is
      # excluded here, exactly as the packages and checks that reuse it exclude
      # it, so this build never needs the webkitgtk stack.
      cargoArtifacts = cacheRust (toolchain.craneLib.buildDepsOnly (commonArgs
        // {
          cargoExtraArgs = "--locked --workspace --exclude foundry-circle-desktop";
        }));
      # The window links wry/webkitgtk, so its dependencies are built once, on
      # their own, with the GTK inputs available.
      desktopCargoArtifacts = cacheRust (toolchain.craneLib.buildDepsOnly (commonArgs
        // {
          pname = "foundry-circle-desktop";
          cargoExtraArgs = "--locked -p foundry-circle-desktop";
          nativeBuildInputs = desktopNativeBuildInputs;
          buildInputs = desktopBuildInputs;
        }));
      # The public PIXI bundle matches Foundry 14.367 byte for byte. Never
      # bring the licensed Foundry package into the test or release closure.
      pixi = pkgs.fetchurl {
        url = "https://cdn.jsdelivr.net/npm/pixi.js@7.4.3/dist/pixi.min.js";
        hash = "sha256-cSo+GUOwYqkH2GxbtWtnx7MqPwOzZUdosAtwFtMKJMY=";
      };
      cargoPackage = cacheRust (toolchain.craneLib.buildPackage (commonArgs
        // {
          inherit cargoArtifacts;
          # The desktop window is a GTK binary of its own; keep it out of the
          # headless CLI package and its dependency closure.
          cargoExtraArgs = "--workspace --all-features --exclude foundry-circle-desktop";
          # Driver tests run the fixed Foundry scripts under node; check inputs
          # stay out of the package's runtime closure.
          nativeCheckInputs = [pkgs.nodejs pkgs.postgresql];
          preCheck = ''
            export SSL_CERT_FILE="${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
          '';
          postCheck = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
            export FOUNDRY_CHROMIUM="${pkgs.chromium}/bin/chromium"
            export FOUNDRY_TEST_PIXI="${pixi}"
            # Chromium needs a font to render its built-in HTTP error pages
            # even in headless mode. The build sandbox has no system fonts.
            export FONTCONFIG_FILE="${pkgs.makeFontsConf {fontDirectories = [pkgs.dejavu_fonts];}}"
            export HOME="$TMPDIR/chromium-home"
            mkdir -p "$HOME"
            cargo test --release --locked --workspace --all-features --exclude foundry-circle-desktop \
              --lib driver::live::headless:: -- --ignored --test-threads=1
          '';
        }));
      fetchPackage = cacheRust (toolchain.craneLib.buildPackage (commonArgs
        // {
          pname = "foundryvtt-fetch";
          cargoExtraArgs = "-p foundryvtt-fetch --bins";
        }));
      uploadPackage = cacheRust (toolchain.craneLib.buildPackage (commonArgs
        // {
          pname = "foundry-circle-upload";
          cargoExtraArgs = "-p foundry-circle-upload --bins";
        }));
      # The window links wry/webkitgtk, so it is built on its own target gate
      # instead of inside the shared `--workspace` CLI build.
      desktopPackage = cacheRust (toolchain.craneLib.buildPackage (commonArgs
        // {
          pname = "foundry-circle-desktop";
          cargoExtraArgs = "-p foundry-circle-desktop --bins";
          cargoArtifacts = desktopCargoArtifacts;
          nativeBuildInputs =
            desktopNativeBuildInputs
            ++ pkgs.lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.wrapGAppsHook3;
          buildInputs = desktopBuildInputs;
        }));
      # The game-master tools ship on all three platforms; the server and the
      # three fetch binaries stay in the Linux archive. The server is not a
      # static ELF (it carries the web assets and its runtime), so nix-bundle
      # backs the Linux release contract.
      gmBins = ["foundry-circle-upload" "foundry-circle-desktop"];
      portableRelease =
        if system == "x86_64-linux"
        then
          harbor-rs-bundle.lib.mkPortableBinaryRelease {
            inherit pkgs;
            pname = "foundry-circle";
            version = foundryVersion;
            artifacts.x86_64-linux.entries = {
              foundry-circle.package = dioxusPackage;
              foundryvtt-fetch.package = fetchPackage;
              foundryvtt-fetchd.package = fetchPackage;
              foundryvtt-fetch-hook.package = fetchPackage;
              foundry-circle-upload.package = uploadPackage;
              foundry-circle-desktop.package = desktopPackage;
            };
          }
        else null;
      # ---- release archives -------------------------------------------------
      # One bundle per system: simit's release matrix builds
      # `packages.<system>.release-bundle` on that platform's runner and merges
      # the archives into the single signed release.
      linuxBins = ["foundry-circle" "foundryvtt-fetch" "foundryvtt-fetchd" "foundryvtt-fetch-hook"] ++ gmBins;
      linuxArchiveName = "foundry-circle-${foundryVersion}-x86_64-linux-nix-bundle.tar.gz";
      windowsArchiveName = "foundry-circle-${foundryVersion}-x86_64-windows.zip";
      darwinArchiveName = "foundry-circle-${foundryVersion}-aarch64-darwin.tar.gz";
      windowsExes = map (binary: "${binary}.exe") gmBins;
      # WebView2Loader.dll is the only non-system DLL the windows-gnu build
      # imports; WebView2 itself ships with Windows 10/11.
      windowsDlls = ["WebView2Loader.dll"];
      # The archive contract as data, so every system renders the same
      # `[package.metadata.binstall]` and `simit release verify` can prove each
      # requested platform from either runner. The publishable bundle stays
      # limited to the archives its own system can build.
      mkArchiveSpec = {
        name,
        system,
        format,
        binaries,
        rustTarget ? null,
        validation ? "none",
      }: {inherit name system format binaries rustTarget validation;};
      linuxArchiveSpec = mkArchiveSpec {
        name = linuxArchiveName;
        system = "x86_64-linux";
        format = "tar.gz";
        validation = "portable-executable";
        binaries = map (binary: "bin/${binary}") linuxBins;
      };
      windowsArchiveSpec = mkArchiveSpec {
        name = windowsArchiveName;
        system = "x86_64-windows";
        rustTarget = "x86_64-pc-windows-gnu";
        format = "zip";
        binaries = windowsExes;
      };
      darwinArchiveSpec = mkArchiveSpec {
        name = darwinArchiveName;
        system = "aarch64-darwin";
        rustTarget = "aarch64-apple-darwin";
        format = "tar.gz";
        binaries = gmBins;
      };
      binstallLib = import "${rs-harbor}/lib/binstall.nix" {inherit (pkgs) lib;};
      # `mkBinstallCheck` reads only descriptors, so the check carries no build
      # dependency on the archives themselves.
      binstallBundle = archives: {
        binstall = binstallLib.mkBinstallMetadata {
          version = foundryVersion;
          inherit archives;
        };
        binstallArchives = archives;
      };
      # Windows x86_64 cross builds. `mkCross.windowsEnv` supplies the MinGW
      # CC/AR/linker and Rust's target-specific flags.
      cross = rs-harbor.lib.mkCross {inherit pkgs system;};
      windowsPackage = crate: {
        pname = "${crate}-windows";
        cargoExtraArgs = "-p ${crate} --bins";
        CARGO_BUILD_TARGET = "x86_64-pc-windows-gnu";
        PKG_CONFIG_ALLOW_CROSS = "1";
        doCheck = false;
        nativeBuildInputs = [cross.mingwCC cross.mingwBinutils];
      };
      windowsUpload = toolchain.craneLib.buildPackage (commonArgs // cross.windowsEnv // windowsPackage "foundry-circle-upload");
      windowsDesktop = toolchain.craneLib.buildPackage (commonArgs
        // cross.windowsEnv
        // windowsPackage "foundry-circle-desktop"
        // {
          # Rust links WebView2Loader.dll as an import; ship the loader the
          # crate vendors so the app runs on a stock Windows.
          postInstall = ''
            loader="$(find -L "$cargoVendorDir" -path '*webview2-com-sys-*/x64/WebView2Loader.dll' -print -quit)"
            test -n "$loader"
            install -m0644 "$loader" "$out/bin/"
          '';
        });
      releaseArtifacts =
        if system == "x86_64-linux"
        then {
          linux = rs-harbor.lib.mkReleaseArtifact {
            inherit pkgs;
            pname = "foundry-circle";
            version = foundryVersion;
            name = linuxArchiveName;
            source = portableRelease.archives.x86_64-linux;
            sourcePath = linuxArchiveName;
            kind = "portable-binary-archive";
            format = "tar.gz";
            system = "x86_64-linux";
            validation = "portable-executable";
            consumable = true;
            binaries = map (binary: "bin/${binary}") linuxBins;
          };
          windows = rs-harbor.lib.mkReleaseArchive {
            inherit pkgs;
            pname = "foundry-circle";
            version = foundryVersion;
            name = windowsArchiveName;
            package = windowsDesktop;
            entries =
              pkgs.lib.mapAttrs' (binary: package: {
                name = "${binary}.exe";
                value = {
                  source = "${package}/bin/${binary}.exe";
                  mode = "0755";
                };
              }) {
                foundry-circle-upload = windowsUpload;
                foundry-circle-desktop = windowsDesktop;
              }
              // pkgs.lib.genAttrs windowsDlls (name: {
                source = "${windowsDesktop}/bin/${name}";
                mode = "0644";
              });
            kind = "binary";
            format = "zip";
            system = "x86_64-windows";
            rustTarget = "x86_64-pc-windows-gnu";
            consumable = true;
          };
        }
        else if system == "aarch64-darwin"
        then {
          darwin = rs-harbor.lib.mkReleaseArchive {
            inherit pkgs;
            pname = "foundry-circle";
            version = foundryVersion;
            name = darwinArchiveName;
            package = uploadPackage;
            entries = {
              foundry-circle-upload = {
                source = "${uploadPackage}/bin/foundry-circle-upload";
                mode = "0755";
              };
              foundry-circle-desktop = {
                source = "${desktopPackage}/bin/foundry-circle-desktop";
                mode = "0755";
              };
            };
            kind = "binary";
            format = "tar.gz";
            system = "aarch64-darwin";
            rustTarget = "aarch64-apple-darwin";
            consumable = true;
          };
        }
        else {};
      releaseBundle =
        if releaseArtifacts == {}
        then null
        else
          rs-harbor.lib.mkReleaseBundle {
            inherit pkgs;
            pname = "foundry-circle";
            version = foundryVersion;
            artifacts = releaseArtifacts;
          };
      dioxusPackage = cacheDioxus (rs-harbor.lib.mkDioxusFullstackPackage {
        inherit pkgs src;
        inherit (wasmToolchain) craneLib;
        inherit (wasmToolchain) rustToolchain;
        inherit (dioxusPins) dioxusCli wasmBindgenCli;
        cargoLock = ./Cargo.lock;
        pname = "foundry-circle";
        version = foundryVersion;
        package = "foundry-circle";
        binary = "foundry-circle";
        serverInstallName = "foundry-circle";
        # Dioxus fullstack emits the server artifact as `server`; the Cargo
        # binary remains foundry-circle and is selected above.
        serverBinary = "server";
        profile = "release";
        debugSymbols = false;
        noDefaultFeatures = true;
        webFeatures = ["web"];
        serverFeatures = ["server"];
        publicSubdir = "share/foundry-circle/public";
        wrapServer = false;
      });
      treefmtEval = extraInputs.treefmt-nix.lib.evalModule pkgs (import ./nix/treefmt.nix);
      # Public landing page and mdBook docs at the deployment root; the broker
      # owns every route under /api on the same host. plinth and the theme
      # broker do not ship x86_64-darwin outputs, so that system gets no docs
      # or site attribute.
      docsSite =
        if pkgs.lib.hasAttr system plinth.packages
        then
          harbor-projects.lib.mkDocsSite {
            inherit pkgs;
            projectSiteLib = import "${plinth}/nix/project-site.nix" {
              inherit pkgs;
              inherit (pkgs) lib;
              plinthProject = plinth.packages.${system}.plinth-project;
            };
            pname = "foundry-circle";
            domain = "vtt.tartanoglu.com";
            src = ./docs;
            configPath = ./website/plinth-project.toml;
            brokerCss = nix-theme-broker.packages.${system}.web-theme-blackbox-honey;
          }
        else null;
      preCommit = extraInputs.git-hooks.lib.${system}.run {
        src = ./.;
        hooks = import ./nix/pre-commit.nix {
          inherit pkgs;
          treefmtWrapper = treefmtEval.config.build.wrapper;
          inherit (toolchain) rustToolchain;
        };
      };
      packageFixtureSource = pkgs.runCommand "foundry-package-fixture-source" {} ''
        mkdir -p "$out/module"
        cat > "$out/module/module.json" <<'JSON'
        {"id":"phase-two-fixture","version":"1.2.3","download":"https://example.invalid/phase-two-fixture.zip","compatibility":{"minimum":"13","verified":"14"}}
        JSON
        printf 'fixture\n' > "$out/module/content.txt"
      '';
      packageFixture = import ./nix/package-output.nix {
        inherit (nixpkgs) lib;
        inherit pkgs;
        source = packageFixtureSource;
        kind = "module";
        id = "phase-two-fixture";
        version = "1.2.3";
        manifestName = "module.json";
        manifestUrl = "https://example.invalid/module.json";
        url = "https://example.invalid/phase-two-fixture.zip";
        hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        downloadUrl = "https://example.invalid/phase-two-fixture.zip";
        compatibility = {
          minimum = "13";
          verified = "14";
        };
      };
      publishedPackages = [dioxusPackage fetchPackage];
      # The companion Foundry module, installed from this checkout by a host's
      # `declarativePackages` entry.
      foundryModule = import ./nix/foundry-module.nix {
        inherit (nixpkgs) lib;
        inherit pkgs;
        version = foundryVersion;
      };
      devShell = toolchain.craneLib.devShell {
        checks = self.checks.${system};
        packages = with pkgs;
          [cargo-deny cargo-nextest cargo-audit jq mdbook postgresql pre-commit rust-analyzer]
          ++ desktopNativeBuildInputs
          ++ preCommit.enabledPackages;
        # Building the workspace reaches the desktop crate, which needs the
        # webkitgtk stack to link.
        buildInputs = desktopBuildInputs;
        inherit (preCommit) shellHook;
      };
    in {
      packages =
        {
          default = dioxusPackage;
          foundry-circle = dioxusPackage;
          foundry-circle-cli = cargoPackage;
          foundry-circle-upload = uploadPackage;
          foundryvtt-fetch = fetchPackage;
          foundryvtt-fetchd = fetchPackage;
          foundryvtt-fetch-hook = fetchPackage;
          foundry-circle-module = foundryModule;
        }
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.isLinux || pkgs.stdenv.hostPlatform.isDarwin) {
          # A webkitgtk window on Linux, WKWebView on macOS.
          foundry-circle-desktop = desktopPackage;
        }
        // pkgs.lib.optionalAttrs (system == "x86_64-linux") {
          # MinGW cross builds; the release zip ships both.
          foundry-circle-upload-windows = windowsUpload;
          foundry-circle-desktop-windows = windowsDesktop;
        }
        // pkgs.lib.optionalAttrs (releaseBundle != null) {
          release-bundle = releaseBundle;
        }
        // pkgs.lib.optionalAttrs (docsSite != null) {
          docs = docsSite.docs;
          site = docsSite.site;
          website = docsSite.site;
        };

      apps =
        {
          default = {
            type = "app";
            program = "${dioxusPackage}/bin/foundry-circle";
          };
        }
        // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          # Simit prebuild publication on trunk (secret ATTIC_TOKEN). Linux
          # outputs only: the packages canix consumes, pushed to the public
          # canix cache. Never add a path that reaches the licensed Foundry
          # package (see checks.published-closure-unlicensed).
          push-flake-inputs = rs-harbor.lib.mkAtticPush {
            inherit pkgs;
            flake = ".";
            paths = publishedPackages;
            adapter = rs-harbor.lib.mkAdapter {
              attic = {
                endpoint = "https://attic.candee.baby";
                cache = "canix";
                tokenEnvVar = "ATTIC_TOKEN";
              };
            };
          };
        };

      formatter = treefmtEval.config.build.wrapper;

      checks =
        {
          default = cargoPackage;
          packaged-console-assets =
            pkgs.runCommand "packaged-console-assets" {
              nativeBuildInputs = [pkgs.curl pkgs.nodejs];
              SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
            } ''
              node ${./nix/tests/packaged-console-assets.mjs} ${dioxusPackage}
              touch "$out"
            '';
          # The packaged broker must embed every migration: an empty migrator
          # still "succeeds" and leaves the database without tables.
          packaged-migrations = pkgs.runCommand "packaged-migrations" {} ''
            set -eu
            for migration in ${./crates/foundry-circle/migrations}/*.sql; do
              # sqlx embeds the SQL verbatim; its longest line is distinctive.
              line=$(awk 'length > max { max = length; line = $0 } END { print line }' "$migration")
              if ! grep -aqF -- "$line" ${dioxusPackage}/bin/foundry-circle; then
                echo "packaged broker lacks migration $(basename "$migration")" >&2
                exit 1
              fi
            done
            touch "$out"
          '';
          # The docs book, its SUMMARY reachability, the /docs/ mount and the
          # deployment domain contract are shared harbor-projects checks.
          # The public cache must never receive licensed Foundry VTT content.
          published-closure-unlicensed =
            pkgs.runCommand "published-closure-unlicensed" {
              closure = pkgs.closureInfo {rootPaths = publishedPackages;};
            } ''
              set -eu
              if grep -iE 'foundryvtt-[0-9]|foundryvtt.*\.zip|FoundryVTT-.*\.zip|-foundryvtt$' "$closure/store-paths"; then
                echo 'published closure reaches licensed Foundry VTT content' >&2
                exit 1
              fi
              touch "$out"
            '';
          formatting = treefmtEval.config.build.check self;
          fmt = toolchain.craneLib.cargoFmt {
            inherit src;
            pname = "foundry-circle";
          };
          doctests = toolchain.craneLib.cargoTest (commonArgs
            // {
              inherit cargoArtifacts;
              cargoTestExtraArgs = "--workspace --all-features --exclude foundry-circle-desktop --doc";
              preBuild = ''
                # The RSA advisory waiver is valid only while SQLx's MySQL
                # backend is absent from every enabled target's compiled graph.
                cargo tree --workspace --all-features --target all --locked \
                  --prefix none --edges normal,build,dev > compiled-dependencies.txt
                if grep -Eq '^rsa v[0-9]' compiled-dependencies.txt; then
                  echo "RSA is now compiled: remove and re-review RUSTSEC-2023-0071 waiver" >&2
                  exit 1
                fi
              '';
            });
          clippy = cacheRust (toolchain.craneLib.cargoClippy (commonArgs
            // {
              inherit cargoArtifacts;
              # The desktop crate embeds tartan-ui's stylesheet and the console
              # pulls tartan-ui's `web` feature: in one resolve that pair is a
              # `compile_error`, so the GUI is linted by `clippy-desktop`.
              cargoClippyExtraArgs = "--workspace --all-targets --all-features --exclude foundry-circle-desktop -- --deny warnings";
            }));
          clippy-desktop = cacheRust (toolchain.craneLib.cargoClippy (commonArgs
            // {
              cargoArtifacts = desktopCargoArtifacts;
              cargoClippyExtraArgs = "-p foundry-circle-desktop --all-targets -- --deny warnings";
              nativeBuildInputs = desktopNativeBuildInputs;
              buildInputs = desktopBuildInputs;
            }));
          foundry-package-fixture = packageFixture;
          foundry-circle-module = foundryModule;
          foundry-module = import ./nix/tests/module.nix {
            inherit nixpkgs pkgs;
          };
          foundry-reconcile-vm = import ./nix/tests/reconcile.nix {
            inherit pkgs;
            foundryvttFetch = fetchPackage;
          };
          # Fail until the publishable crate carries the exact
          # [package.metadata.binstall] block and every archive ships its bins.
          # foundryvtt-fetch is the only crates.io crate and ships in the Linux
          # archive only.
          binstall-metadata = rs-harbor.lib.mkBinstallCheck {
            inherit pkgs;
            bundle = binstallBundle [linuxArchiveSpec];
            cargoToml = ./crates/foundryvtt-fetch/Cargo.toml;
          };
          # The game-master tools ship on Linux, Windows and macOS; this check's
          # binstall targets are the platform contract simit release verify
          # proves from either release runner.
          binstall-metadata-foundry-circle-upload = rs-harbor.lib.mkBinstallCheck {
            inherit pkgs;
            bundle = binstallBundle [linuxArchiveSpec windowsArchiveSpec darwinArchiveSpec];
            cargoToml = ./crates/foundry-circle-upload/Cargo.toml;
          };
        }
        // pkgs.lib.optionalAttrs (docsSite != null) docsSite.checks;

      devShells = {
        default = devShell;
        msrv = pkgs.mkShell {
          inputsFrom = [(devShell.overrideAttrs (_: {shellHook = "";}))];
          packages = [pkgs.rust-bin.stable."1.93.0".minimal];
          RUSTFLAGS = "";
          CARGO_ENCODED_RUSTFLAGS = "";
          RUSTC_WRAPPER = "";
        };
        # Simit's generated publish workflow uses this named shell for the
        # crate documentation gate.
        docs = devShell;
      };
    };
  in
    flake-parts.lib.mkFlake {inherit inputs;} {
      imports = [flake-parts.flakeModules.partitions];
      systems = ["x86_64-linux" "aarch64-linux" "aarch64-darwin"];

      perSystem = {system, ...}: let
        s = mkSystem {inherit system;};
      in {
        inherit (s) packages apps;
      };

      partitions.dev = {
        extraInputsFlake = ./dev;
        module = {inputs, ...}: {
          perSystem = {system, ...}: let
            s = mkSystem {
              inherit system;
              extraInputs = inputs;
            };
          in {
            inherit (s) formatter checks devShells;
          };
        };
      };
      partitionedAttrs = {
        formatter = "dev";
        checks = "dev";
        devShells = "dev";
      };

      flake = {
        lib.mkFoundryPackage = {pkgs, ...} @ args:
          import ./nix/package.nix {
            inherit (nixpkgs) lib;
            inherit pkgs;
          } (builtins.removeAttrs args ["pkgs"]);
        nixosModules.default = import ./nix/module.nix;
        # Composition surface for a consumer that wants the upstream native
        # Foundry service plus the companion broker. Canix supplies the concrete
        # package, host policy, credentials, and route values.
        nixosModules.foundry-stack = {
          _module.args.nixFoundryvtt = nix-foundryvtt;
          imports = [
            nix-foundryvtt.nixosModules.foundryvtt
            (import ./nix/addons.nix)
            (import ./nix/acquisition.nix)
            (import ./nix/module.nix)
            (
              {
                lib,
                config,
                ...
              }: {
                # Foundry serves the uploaded assets itself, so the broker's
                # directory appears read-only at the data-relative prefix it
                # reports to clients (`services.foundryvtt.dataDir`/Data/<prefix>).
                config = lib.mkIf config.services.foundry-circle.assets.enable {
                  systemd.services.foundryvtt.serviceConfig.BindReadOnlyPaths = [
                    "${config.services.foundry-circle.assets.directory}:${config.services.foundryvtt.dataDir}/Data/${config.services.foundry-circle.assets.prefix}"
                  ];
                  # `Data` is created explicitly: otherwise tmpfiles would make it
                  # root-owned on a fresh dataDir and Foundry could not write there.
                  systemd.tmpfiles.rules = [
                    "d ${config.services.foundryvtt.dataDir}/Data - foundryvtt foundryvtt"
                    "d ${config.services.foundryvtt.dataDir}/Data/${config.services.foundry-circle.assets.prefix} 0755 foundryvtt foundryvtt"
                  ];
                };
              }
            )
          ];
        };
      };
    };
}
