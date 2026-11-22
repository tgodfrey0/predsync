pipeline {
    agent any

    stages {
        stage('fmt') {
            steps {
                sh 'cargo fmt --all -- --check'
            }
        }
        stage('clippy') {
            steps {
                sh 'cargo clippy --workspace --all-targets -- -D warnings'
            }
        }
        stage('test') {
            steps {
                sh 'cargo test --workspace'
            }
        }
        stage('embedded-build') {
            steps {
                sh 'cargo build -p predsync-core --no-default-features --features alloc --target thumbv7em-none-eabihf'
            }
        }
        stage('reference-model') {
            steps {
                sh 'if [ -f tests/reference/run_vectors.py ]; then python3 tests/reference/run_vectors.py; else echo "Reference model not yet implemented (M1)"; fi'
            }
        }
        stage('docs') {
            steps {
                echo 'Placeholder: mdBook and API docs (M15)'
            }
        }
        stage('wheels') {
            steps {
                echo 'Placeholder: PyPI wheels (M12)'
            }
        }
    }
}
