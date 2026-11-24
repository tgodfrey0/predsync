pipeline {
    agent any

    triggers {
        cron('H 3 * * *')
    }

    stages {
        stage('fmt') {
            steps {
                sh 'pixi run fmt'
            }
        }
        stage('clippy') {
            steps {
                sh 'pixi run clippy'
            }
        }
        stage('test') {
            steps {
                sh 'pixi run tests'
            }
        }
        stage('c-header') {
            steps {
                sh 'pixi run c-header-check'
            }
        }
        stage('c-abi') {
            steps {
                sh 'pixi run c-abi'
            }
        }
        stage('embedded-build') {
            steps {
                sh 'pixi run embedded-build'
            }
        }
        // Preferred: qemu-system-arm on the agent image PATH; the task has a pinned local fallback.
        stage('qemu-determinism') {
            steps {
                sh 'pixi run qemu-determinism'
            }
        }
        stage('fuzz') {
            steps {
                sh 'pixi run fuzz'
            }
        }
        stage('fuzz-acceptance') {
            when {
                triggeredBy 'TimerTrigger'
            }
            steps {
                sh 'pixi run fuzz-acceptance'
            }
        }
        stage('reference-tests') {
            steps {
                sh 'pixi run reference-tests'
            }
        }
        stage('reference-model') {
            steps {
                sh 'pixi run reference-model'
            }
        }
        stage('differential-full') {
            when {
                triggeredBy 'TimerTrigger'
            }
            steps {
                sh 'pixi run differential-full'
            }
        }
        stage('examples') {
            steps {
                sh 'pixi run examples'
            }
        }
        stage('docs') {
            steps {
                sh 'pixi run docs'
            }
        }
        stage('publish-dry-run') {
            when {
                triggeredBy 'TimerTrigger'
            }
            steps {
                sh 'pixi run publish-dry-run'
            }
        }
        stage('wheels') {
            steps {
                sh 'pixi run python-wheel'
            }
        }
        stage('python-bindings') {
            steps {
                sh 'pixi run python-tests'
            }
        }
    }
}
