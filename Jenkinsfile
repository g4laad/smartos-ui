/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

@Library('jenkins-joylib@v1.0.8') _

pipeline {

    agent {
        label joyCommonLabels(image_ver: '21.4.0', pi:'20210826T002459Z')
    }

    options {
        buildDiscarder(logRotator(numToKeepStr: '30'))
        timestamps()
    }

    stages {
        stage('prerequisites') {
            steps {
                sh('git submodule update --init deps/eng')
                sh('make nodejs')
                sh('make rust-fetch')
                sh('test "$(rust/toolchains/1.75.0-x86_64-unknown-illumos-boostrap/bin/rustc --version | cut -d" " -f2)" = 1.75.0')
            }
        }
        stage('check') {
            steps{
                sh('make check')
            }
        }
        stage('test') {
            steps{
                sh('make test')
            }
        }
        stage('delivery regressions') {
            steps {
                sh('make test-delivery')
            }
        }
        stage('make publish') {
            steps {
                sh('make publish bits-upload')
            }
        }
    }

    post {
        always {
            joySlackNotifications()
            joySlackNotifications(channel: 'cloud-smartos')
        }
    }
}
