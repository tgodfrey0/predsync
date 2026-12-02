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

/** The release stages accept Jenkins' TAG_NAME or derive it from the checkout. */
def releaseTag() {
    if (env.TAG_NAME) {
        return env.TAG_NAME
    }
    return sh(script: 'git describe --exact-match --tags HEAD', returnStdout: true).trim()
}

/**
 * Extract the repository name from a GitHub HTTPS or SSH remote URL.
 */
def githubRepoFromUrl(String url) {
    if (!url) {
        return null
    }
    def matcher = url =~ /(?:github\.com[:\/])[^\/]+\/([^\/]+?)(?:\.git)?\/?$/
    return matcher.find() ? matcher.group(1) : null
}

/**
 * Extract the repository owner from a GitHub HTTPS or SSH remote URL.
 */
def githubOwnerFromUrl(String url) {
    if (!url) {
        return null
    }
    def matcher = url =~ /(?:github\.com[:\/])([^\/]+)\/[^\/]+?(?:\.git)?\/?$/
    return matcher.find() ? matcher.group(1) : null
}

/**
 * Publish a commit status for the GitHub build that triggered this run.
 * The guard keeps timer/manual builds without SCM information quiet.
 */
def notifyGithub(String status, String description) {
    if (!env.TARGET_SHA || !env.GH_REPO) {
        return
    }
    githubNotify(
        credentialsId: 'tgodfrey0-jenkins-pat',
        account: env.GH_OWNER ?: 'tgodfrey0',
        repo: env.GH_REPO,
        sha: env.TARGET_SHA,
        context: 'jenkins/pixi-ci',
        status: status,
        description: description
    )
}

/** Status reporting must never turn a green build red. */
def notifyGithubSafe(String status, String description) {
    try {
        notifyGithub(status, description)
    } catch (Throwable t) {
        echo "GitHub status notification (${status}) failed: ${t}"
    }
}

/** Derive the target commit/repo from SCM and mark the check as running. */
def initGithubStatus(def scmVars) {
    if (scmVars?.GIT_COMMIT) {
        env.TARGET_SHA = scmVars.GIT_COMMIT
    }
    def url = scmVars?.GIT_URL
    env.GH_OWNER = githubOwnerFromUrl(url) ?: 'tgodfrey0'
    env.GH_REPO = githubRepoFromUrl(url)
    echo "GitHub status target: ${env.GH_OWNER}/${env.GH_REPO} @ ${env.TARGET_SHA}"
    notifyGithubSafe('PENDING', 'Jenkins pixi-ci started')
}

pipeline {
    agent any

    options {
        skipDefaultCheckout()
    }

    triggers {
        // Drives the long-running fuzz-acceptance, differential-full and
        // publish-dry-run stages; GitHub webhooks drive every other build.
        // The Jenkins job must also be configured to build tag refs (for
        // example `refs/tags/*`); only those builds can reach the Release stages.
        cron('H */12 * * *')
    }

    stages {
        stage('bootstrap') {
            steps {
                script {
                    def scmVars = checkout scm
                    initGithubStatus(scmVars)
                }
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
        stage('release-verify') {
            when {
                buildingTag()
            }
            steps {
                script {
                    env.TAG_NAME = releaseTag()
                    echo "Release verification for ${env.TAG_NAME}"
                }
                pixiRun 'release-check --tag "$TAG_NAME"'
                pixiRun 'publish-dry-run'
            }
        }
        stage('release-artifacts') {
            when {
                buildingTag()
            }
            steps {
                pixiRun 'wheels'
                pixiRun 'c-release-archive'
                pixiRun 'release-check --tag "$TAG_NAME" --artifacts'
            }
        }
        // `agent none` keeps the approval from holding a Jenkins executor.
        stage('release-approval') {
            when {
                buildingTag()
            }
            agent none
            options {
                timeout(time: 30, unit: 'MINUTES')
            }
            steps {
                input message: "Publish ${env.TAG_NAME} to crates.io and PyPI?", ok: 'Publish'
            }
        }
        stage('release-publish') {
            when {
                buildingTag()
            }
            steps {
                withCredentials([
                    string(credentialsId: 'crates-io-token', variable: 'CARGO_REGISTRY_TOKEN'),
                    string(credentialsId: 'pypi-token', variable: 'MATURIN_PYPI_TOKEN'),
                ]) {
                    pixiRun 'python tools/publish_crates.py'
                    pixiRun 'python tools/publish_pypi.py'
                }
            }
        }
    }

    post {
        success {
            notifyGithubSafe('SUCCESS', 'Jenkins pixi-ci passed')
        }
        unstable {
            notifyGithubSafe('ERROR', 'Jenkins pixi-ci unstable')
        }
        failure {
            notifyGithubSafe('FAILURE', 'Jenkins pixi-ci failed')
        }
        aborted {
            notifyGithubSafe('ERROR', 'Jenkins pixi-ci aborted')
        }
        notBuilt {
            notifyGithubSafe('ERROR', 'Jenkins pixi-ci not built')
        }
    }
}
