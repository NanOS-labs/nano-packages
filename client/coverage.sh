#!/bin/sh
# napcore 100% line-coverage gate. Run from client/.
exec cargo llvm-cov -p napcore --ignore-filename-regex 'testsys\.rs' --fail-under-lines 100 "$@"
