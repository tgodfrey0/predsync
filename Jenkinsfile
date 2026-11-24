/**
 * Run a pixi task from either PATH or the standard user install location.
 *
 * Jenkins executes `sh` steps with a non-login shell, so ~/.pixi/bin is not
 * necessarily on PATH even when pixi is installed there.
 */
def pixiRun(String task) {
    sh """
        set -eu
        PIXI="\$(command -v pixi || true)"
        [ -n "\$PIXI" ] || PIXI="\${HOME}/.pixi/bin/pixi"
        [ -x "\$PIXI" ] || { echo "pixi not found on PATH or at ~/.pixi/bin/pixi" >&2; exit 127; }
        "\$PIXI" run ${task}
    """
}

pipeline {
    agent any

    triggers {
        cron('H 3 * * *')
    }

    stages {
        stage('bootstrap') {
            steps {
                sh '''
                    set -eu
                    command -v curl >/dev/null 2>&1 || {
                        echo "missing prerequisite: curl (needed to install pixi)" >&2
                        exit 1
                    }
                    if ! command -v pixi >/dev/null 2>&1; then
                        curl -fsSL https://pixi.sh/install.sh | bash
                    fi
                    PIXI="$(command -v pixi || true)"
                    [ -n "$PIXI" ] || PIXI="${HOME}/.pixi/bin/pixi"
                    [ -x "$PIXI" ] || {
                        echo "pixi not found on PATH or at ~/.pixi/bin/pixi" >&2
                        exit 1
                    }
                    "$PIXI" --version

                    # The pixi environment provides the pinned Rust toolchain.
                    # Install the embedded std components into its sysroot; no
                    # rustup installation is required on the agent.
                    "$PIXI" install
                    "$PIXI" run rust-targets

                    if ! "$PIXI" run sh -c 'c++ --version >/dev/null 2>&1 || clang++ --version >/dev/null 2>&1'; then
                        echo "missing prerequisite: a C++ compiler for libFuzzer in the pixi environment" >&2
                        exit 1
                    fi

                    if command -v qemu-system-arm >/dev/null 2>&1; then
                        qemu-system-arm --version
                    else
                        echo "note: qemu-system-arm absent; qemu-determinism will use its pinned local fallback"
                    fi
                '''
            }
        }
        stage('fmt') {
            steps {
                pixiRun 'fmt'
            }
        }
        stage('clippy') {
            steps {
                pixiRun 'clippy'
            }
        }
        stage('test') {
            steps {
                pixiRun 'tests'
            }
        }
        stage('c-header') {
            steps {
                pixiRun 'c-header-check'
            }
        }
        stage('c-abi') {
            steps {
                pixiRun 'c-abi'
            }
        }
        stage('embedded-build') {
            steps {
                pixiRun 'embedded-build'
            }
        }
        // Preferred: qemu-system-arm on the agent image PATH; the task has a pinned local fallback.
        stage('qemu-determinism') {
            steps {
                pixiRun 'qemu-determinism'
            }
        }
        stage('fuzz') {
            steps {
                pixiRun 'fuzz'
            }
        }
        stage('fuzz-acceptance') {
            when {
                triggeredBy 'TimerTrigger'
            }
            steps {
                pixiRun 'fuzz-acceptance'
            }
        }
        stage('reference-tests') {
            steps {
                pixiRun 'reference-tests'
            }
        }
        stage('reference-model') {
            steps {
                pixiRun 'reference-model'
            }
        }
        stage('differential-full') {
            when {
                triggeredBy 'TimerTrigger'
            }
            steps {
                pixiRun 'differential-full'
            }
        }
        stage('examples') {
            steps {
                pixiRun 'examples'
            }
        }
        stage('docs') {
            steps {
                pixiRun 'docs'
            }
        }
        stage('publish-dry-run') {
            when {
                triggeredBy 'TimerTrigger'
            }
            steps {
                pixiRun 'publish-dry-run'
            }
        }
        stage('wheels') {
            steps {
                pixiRun 'python-wheel'
            }
        }
        stage('python-bindings') {
            steps {
                pixiRun 'python-tests'
            }
        }
    }
}
