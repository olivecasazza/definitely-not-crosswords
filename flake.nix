{
  description = "definitely-not-crosswords — Rust/Dioxus crossword app (Axum server + wasm frontend + Tauri desktop). The Rust workspace lives in ./client; this flake packages the deployable server image.";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    sops-nix.url = "github:Mic92/sops-nix";
    hydra-src = {
      url = "github:olivecasazza/hydra/4060fb888f85b3c273ac56cae665e7c99e99fe1c";
      flake = false;
    };
    # The Rust workspace (crossword-server / crossword-web / crossword-desktop)
    # is its own flake; this one consumes its packages for deployment.
    client.url = "path:./client";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      sops-nix,
      client,
      hydra-src,
    }:
    let
      systems = flake-utils.lib.defaultSystems;
      ci = import "${hydra-src}/lib/ci.nix" {
        inherit (nixpkgs) lib;
      };
      buildFor =
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            config.allowUnfree = true;
          };

        # DEF-317: `client` is a `path:` input, and a `path:` input carries
        # NEITHER `rev` NOR `dirtyRev` — only `sourceInfo`/`narHash`. So the
        # client flake cannot see that it is being built from git, and its own
        # `self.rev`/`dirtyRev` fallback is dead code under this flake: every
        # `.#dockerImage` baked `BUILD_SHA="unknown"` into the server binary and
        # the wasm bundle, so `/api/config` reported `"buildSha":"unknown"` on
        # both hosts and the deploy readiness gates could never match a tag.
        #
        # This flake CAN see the rev — buildbot, `nix build .#dockerImage` and
        # `nix develop` all evaluate it from a git checkout — so it is the one
        # that knows the commit, and it hands it down. `packagesFor` is the
        # client flake's provenance-aware entry point; calling it with an empty
        # `buildSha` reproduces the old behaviour exactly, so this is the only
        # place the sha is threaded.
        #
        # This also retires #241's `CROSSWORDS_BUILD_SHA` handoff in ci.yaml from
        # load-bearing to a redundant convenience: `resolveBuildSha` still
        # prefers the env var, so ci.yaml keeps working unchanged, but it is no
        # longer the only thing standing between a build and a real buildSha.
        clientFor = client.packagesFor.${system} { buildSha = self.rev or self.dirtyRev or ""; };

        crossword-server = clientFor.packages.crossword-server;
        crossword-web = clientFor.packages.crossword-web;
        crossword-tools = clientFor.packages.crossword-tools;
        crossword-desktop = clientFor.packages.crossword-desktop;

        # Runtime assets for the generator (embedding model + WordNet dictionary),
        # fetched and verified by hash. This is the Rust/Nix replacement for
        # scripts/prepare_crossword_assets.mjs — the files are gitignored, so they
        # can't be vendored from source. Hashes mirror data/crossword/manifest.json.
        modelBase = "https://huggingface.co/Xenova/all-MiniLM-L6-v2/resolve/main";
        modelFile =
          path: hash:
          pkgs.fetchurl {
            url = "${modelBase}/${path}";
            inherit hash;
          };
        wordnetTar = pkgs.fetchurl {
          # Princeton's host has returned 404 to builders; the second URL is
          # an unmodified copy kept as a release asset of this repository.
          urls = [
            "https://wordnetcode.princeton.edu/wn3.1.dict.tar.gz"
            "https://github.com/olivecasazza/definitely-not-crosswords/releases/download/assets-wordnet-3.1/wn3.1.dict.tar.gz"
          ];
          hash = "sha256-P32L6O9uzHFn05sQ1mlU7HNCgLW9zVf32er+Qp0Rwio=";
        };
        crosswordAssets = pkgs.runCommand "crossword-assets" { } ''
          model=$out/crossword/models/all-MiniLM-L6-v2
          mkdir -p $out/crossword/wordnet $model/onnx
          tar -xzf ${wordnetTar} -C $out/crossword/wordnet            # creates dict/
          cp ${modelFile "config.json" "sha256-cTUUn3z/oaVzRmxuTYQj7XO2L9IzLFdb9zig0DP3Dfc="}            $model/config.json
          cp ${modelFile "tokenizer.json" "sha256-2g55kzue1ReYo64niT08X6SiARJs73VYYpbfm00sYqA="}         $model/tokenizer.json
          cp ${modelFile "tokenizer_config.json" "sha256-kmHn15tEyBlcHK2itFPlWwCuuB6QemZkl0tNd3YXKrM="}  $model/tokenizer_config.json
          cp ${modelFile "special_tokens_map.json" "sha256-ttNGvjZqfR1IMy28n987+JYLXYeVIrd5ndulnnYjfuM="} $model/special_tokens_map.json
          cp ${modelFile "vocab.txt" "sha256-B+ztN1zsFE0nyQAkHz4zlHjeyVj5L928VR8pXJkgOKM="}              $model/vocab.txt
          cp ${modelFile "onnx/model_quantized.onnx" "sha256-r9tvGg5FtxXQu5sRdy8DLDmbq9I7/DH+0cFwr8hIvbE="} $model/onnx/model_quantized.onnx
        '';

        # Deployable OCI image: the Axum server serving the wasm bundle on one
        # origin, with the generator assets at the runtime path the server expects
        # (data/crossword relative to WorkingDir). DATABASE_URL / NEXTAUTH_SECRET
        # are injected at runtime (k8s secret).
        dockerImage = pkgs.dockerTools.buildLayeredImage {
          name = "us-central1-docker.pkg.dev/casazza-identity/nixlab/definitely-not-crosswords";
          tag = "latest";
          # cacert for outbound TLS; crossword-tools puts `migrate`/`seed` on PATH
          # for an init job (seed reads data/crossword/wordnet from WORDNET_DICT_DIR
          # / the bundled assets below).
          contents = [
            pkgs.cacert
            crossword-tools
          ];
          config = {
            Cmd = [ "${crossword-server}/bin/crossword-server" ];
            Env = [
              "PORT=3000"
              "WEB_DIST=${crossword-web}"
              "RUST_LOG=info"
              "SSL_CERT_FILE=${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
            ];
            WorkingDir = "/app";
            ExposedPorts."3000/tcp" = { };
          };
          extraCommands = ''
            mkdir -p app/data
            cp -r ${crosswordAssets}/crossword app/data/crossword
          '';
        };
      in
      {
        # DEF-317: the sha the client flake resolved for this system, published so
        # `nix eval .#buildSha.<system>` states it without a builder — the only
        # kind of proof available on a runner with no Nix store contents.
        buildSha = clientFor.buildSha;

        packages = {
          default = crossword-server;
          inherit crossword-server crossword-web dockerImage;
          assets = crosswordAssets;
        };

        hydraJobs = {
          inherit crossword-server dockerImage;
          web = crossword-web;
          # Pre-build the exact environment Paperclip activates so fresh runner
          # pods substitute it instead of compiling the Rust/Dioxus closure.
          paperclip-environment = clientFor.devShells.paperclip;
        };

        # buildbot-nix evaluates `.#checks.<system>` per PR and reports a GitHub
        # commit status for each; GitHub Actions runs no Nix checks. The four
        # deliverables, the deployable image, migration gate, and the canonical
        # client workspace checks all live in this root projection.
        #
        # x86_64-linux only: the buildbot workers are all x86_64-linux, and the
        # other systems' checks fail at eval time (the client's fileset `src` is
        # built during evaluation and no darwin/aarch64 builder exists), so they
        # only produced red statuses. Packages for other systems are unaffected.
        checks = {
          inherit
            crossword-server
            crossword-web
            crossword-tools
            crossword-desktop
            dockerImage
            ;

          # Keep Buildbot's root projection on the exact derivations owned by
          # the client flake. These are aliases, not duplicate recipes: Nix
          # shares each derivation with the nested package/check graph.
          inherit (clientFor.checks)
            cargo-fmt
            cargo-clippy
            cargo-clippy-web
            cargo-test
            cargo-test-server
            cargo-audit
            cargo-deny
            ;

          # Hand-rolled controls where panel-kit has one (raw buttons, tables,
          # unstyled inputs, Buttons whose class drops pk-btn, retired class
          # names). Rules and the `// ui-lint: allow <reason>` escape hatch:
          # scripts/check-ui-components.py.
          ui-components =
            pkgs.runCommand "ui-components"
              {
                nativeBuildInputs = [ pkgs.python3 ];
                src = ./client/web/src;
                script = ./scripts/check-ui-components.py;
              }
              ''
                cp -r $src src
                python3 $script src
                touch $out
              '';

          # The Helm chart: lint, render with defaults and with every optional
          # feature on (network policy, metrics, alerts), and unit-test the
          # alert rules with promtool (charts/tests/prometheusrule.test.yaml).
          chart =
            pkgs.runCommand "chart-checks"
              {
                nativeBuildInputs = [
                  pkgs.kubernetes-helm
                  pkgs.yq-go
                  pkgs.prometheus.cli
                ];
                chart = ./charts/definitely-not-crosswords;
                tests = ./charts/tests;
              }
              ''
                set -euo pipefail
                cp -r $chart chart && chmod -R u+w chart
                helm lint chart
                helm template definitely-not-crosswords chart -n apps > defaults.yaml
                helm template definitely-not-crosswords chart -n apps \
                  --set observability.otel.enabled=true \
                  --set observability.serviceMonitor.enabled=true \
                  --set observability.alerts.enabled=true \
                  --set networkPolicy.enabled=true \
                  --set networkPolicy.database.labels.app=postgres \
                  --set observability.tracing.endpoint=http://tempo:4317 \
                  --set turnstile.existingSecret=app-secrets > full.yaml
                for var in TURNSTILE_SITE_KEY TURNSTILE_SECRET_KEY; do
                  [ "$(yq "select(.kind == \"Deployment\") | .spec.template.spec.containers[0].env[] | select(.name == \"$var\") | .valueFrom.secretKeyRef.name" full.yaml)" = app-secrets ] \
                    || { echo "$var not read from turnstile.existingSecret"; exit 1; }
                done
                # A site key without the secret's location must not render.
                ! helm template definitely-not-crosswords chart -n apps --set turnstile.siteKey=k >/dev/null 2>&1 \
                  || { echo "turnstile.siteKey rendered without turnstile.existingSecret"; exit 1; }
                [ "$(yq 'select(.kind == "Deployment") | .spec.template.spec.containers[0].env[] | select(.name == "OTEL_EXPORTER_OTLP_ENDPOINT") | .value' full.yaml)" = "http://tempo:4317" ] \
                  || { echo "tracing endpoint not passed to the server"; exit 1; }
                ! grep -q OTEL_EXPORTER_OTLP_ENDPOINT defaults.yaml \
                  || { echo "tracing env rendered with default values"; exit 1; }
                for kind in CiliumNetworkPolicy PrometheusRule ServiceMonitor; do
                  [ "$(yq "select(.kind == \"$kind\") | .kind" full.yaml)" = "$kind" ] \
                    || { echo "full render lacks $kind"; exit 1; }
                  [ -z "$(yq "select(.kind == \"$kind\") | .kind" defaults.yaml)" ] \
                    || { echo "$kind rendered with default values"; exit 1; }
                done
                yq 'select(.kind == "PrometheusRule") | .spec' full.yaml > rules.yaml
                promtool check rules rules.yaml
                cp $tests/prometheusrule.test.yaml .
                promtool test rules prometheusrule.test.yaml
                touch $out
              '';

          # The client flake's dev-shell/Paperclip environment proof. Surfaced
          # here because buildbot evaluates the ROOT flake's `.#checks`; the
          # derivation itself lives beside the shell it exercises.
          runner-environment = clientFor.checks.runner-environment;

          # The nested client flake owns the hermetic DB setup; expose its
          # x86_64-linux check here so buildbot's root checks discover it.
          active-game-concurrency = clientFor.checks.active-game-concurrency;

          # Migrations are applied by the `migrate-db` init container at pod
          # start, so before this gate the FIRST place any migration ever ran
          # was a real database. That is how prod silently lost
          # `User."vipPass"` and the whole `Discount` table for six weeks (see
          # migrations/20260812000000_repair_adopted_schema_drift). Runs against
          # a throwaway Postgres inside the build sandbox.
          migrations =
            pkgs.runCommand "migrations-apply-cleanly"
              {
                nativeBuildInputs = [ pkgs.postgresql ];
                migrationsDir = ./client/backend/tools/migrations;
              }
              ''
                set -euo pipefail
                # sqlx rejects socket-dir URLs ("empty host"), so loopback TCP.
                export PGDATA=$TMPDIR/pg PGHOST=127.0.0.1 PGPORT=54329
                initdb -U ci --auth=trust >/dev/null
                pg_ctl -o "-k $TMPDIR -c listen_addresses=127.0.0.1 -p $PGPORT" -w start >/dev/null
                createdb -U ci ci
                export DATABASE_URL="postgresql://ci@127.0.0.1:$PGPORT/ci"
                q() { psql "$DATABASE_URL" -At -c "$1"; }

                # 1. Fresh database: every migration must apply from scratch.
                ${crossword-tools}/bin/migrate
                files=$(ls $migrationsDir/*.sql | wc -l)
                applied=$(q 'select count(*) from _sqlx_migrations')
                echo "migration files: $files / applied: $applied"
                [ "$files" -eq "$applied" ] || { echo "$files migration files but $applied applied rows"; exit 1; }
                # The 2026-06-30 corruption signature: a row inserted by a
                # baseline rather than an actual run.
                [ "$(q 'select count(*) from _sqlx_migrations where execution_time = 0')" -eq 0 ] \
                  || { echo "migration(s) recorded applied without running"; exit 1; }
                [ "$(q 'select count(*) from _sqlx_migrations where success is not true')" -eq 0 ] \
                  || { echo "migration(s) recorded as failed"; exit 1; }

                # 2. Re-running is a no-op: the init container runs on every pod start.
                ${crossword-tools}/bin/migrate
                [ "$(q 'select count(*) from _sqlx_migrations')" = "$applied" ] \
                  || { echo "rerun changed the applied count"; exit 1; }

                # 3. The objects prod actually lost.
                check() { [ "$(q "$2")" = t ] || { echo "missing $1"; exit 1; }; echo "ok  $1"; }
                check 'User."vipPass"' "select exists(select 1 from information_schema.columns where table_name='User' and column_name='vipPass')"
                check 'Discount table' "select exists(select 1 from information_schema.tables where table_name='Discount')"
                check 'Team table' "select exists(select 1 from information_schema.tables where table_name='Team')"
                check 'DailyPick table' "select exists(select 1 from information_schema.tables where table_name='DailyPick')"

                pg_ctl -w stop >/dev/null
                touch $out
              '';

          # The pages, measured in a real browser: the real server and bundle
          # against a throwaway Postgres holding e2e/layout/fixture.sql (long
          # names and titles on purpose), every page at phone, tablet and
          # desktop widths in both themes. Fails on a clipped table header, a
          # control under 44px, overlapping controls, a collapsed table, or an
          # app that does not boot. Rules and exemptions: e2e/layout/probe.py.
          # Fonts are the sandbox's (no network for Google Fonts), so a check
          # that passes here has slack, not a pixel match, against production.
          layout =
            pkgs.runCommand "layout"
              {
                nativeBuildInputs = [
                  pkgs.postgresql
                  (pkgs.python3.withPackages (p: [ p.playwright ]))
                ];
                PLAYWRIGHT_BROWSERS_PATH = pkgs.playwright-driver.browsers;
                PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "true";
                FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
                fixture = ./e2e/layout/fixture.sql;
                probe = ./e2e/layout/probe.py;
              }
              ''
                set -euo pipefail
                export HOME=$TMPDIR
                export PGDATA=$TMPDIR/pg PGHOST=127.0.0.1 PGPORT=54330
                initdb -U ci --auth=trust >/dev/null
                pg_ctl -o "-k $TMPDIR -c listen_addresses=127.0.0.1 -p $PGPORT" -w start >/dev/null
                createdb -U ci ci
                export DATABASE_URL="postgresql://ci@127.0.0.1:$PGPORT/ci"
                ${crossword-tools}/bin/migrate >/dev/null
                psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -q -f $fixture

                APP_ENV=local LOCAL_ADMIN_EMAIL=admin@fixtures.casazza.io \
                  NEXTAUTH_SECRET=layout-check-secret-0123456789abcdef0123456789 \
                  WEB_DIST=${crossword-web} PORT=3311 METRICS_PORT=39466 \
                  ${crossword-server}/bin/crossword-server > server.log 2>&1 &
                server=$!
                for _ in $(seq 1 120); do
                  grep -q 'listening on' server.log && break
                  kill -0 $server || { cat server.log; exit 1; }
                  sleep 0.5
                done
                grep -q 'listening on' server.log || { echo "server never listened"; cat server.log; exit 1; }

                status=0
                BASE_URL=http://127.0.0.1:3311 python3 $probe || status=$?
                kill $server
                pg_ctl -w stop >/dev/null
                [ $status -eq 0 ] || { tail -n 40 server.log; exit $status; }
                touch $out
              '';
        };

        # App development happens in the Rust workspace: `nix develop ./client`.
        # This shell carries DB + secrets tooling (migrations, sops) for repo ops.
        devShells.default = pkgs.mkShell {
          buildInputs = with pkgs; [
            postgresql
            sops
            age
          ];
          shellHook = ''
            echo "definitely-not-crosswords — Rust workspace dev shell is in ./client"
            echo "  nix develop ./client     # cargo / dx / tauri"
            echo "  this shell: psql, sops, age for DB + secrets"
            if [ -f secrets.yaml ]; then
              export NEXTAUTH_SECRET=$(sops decrypt --extract '["NEXTAUTH_SECRET"]' secrets.yaml 2>/dev/null || echo "")
              export DATABASE_URL=$(sops decrypt --extract '["DATABASE_URL"]' secrets.yaml 2>/dev/null || echo "")
            fi
          '';
        };
      };
    perSystem = nixpkgs.lib.genAttrs systems buildFor;
    ciOutputs = ci.mkOutputs {
      inherit systems;
      packageSystems = systems;
      checkSystems = [ "x86_64-linux" ];
      # Hydra's deployed machine pool is x86_64-linux; package/check systems
      # remain unchanged for local/development consumers.
      hydraSystems = [ "x86_64-linux" ];
      buildFor = system: perSystem.${system};
    };
  in
  (flake-utils.lib.eachDefaultSystem (
    system: {
      inherit (perSystem.${system}) buildSha devShells;
    }
  )) // ciOutputs;
}
