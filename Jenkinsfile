pipeline {
    agent any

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
        stage('embedded-build') {
            steps {
                sh 'pixi run embedded-build'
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
