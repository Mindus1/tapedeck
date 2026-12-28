# Programs that only CI runs, as images. ci.yml builds a target of this file to get one, and Dependabot keeps them current.
FROM rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667 AS actionlint

# the version that Alpine's ffmpeg in the real image has: the tests are to run with the same one
FROM mwader/static-ffmpeg:9.1@sha256:dd09509d8c2152bfa601c8c20e3dd166bde906d37951b9f7e8bbd922267f5ac9 AS ffmpeg
