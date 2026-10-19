Run this Unreal project's automation tests and fix the failures: $ARGUMENTS

Use the filter above, or the project's name when there is none. Make sure the editor target is
built (unreal_test__test_info; build it with unreal_build__build if not). Run the tests with
unreal_test__run_tests, poll unreal_test__test_status until it finishes, and read
unreal_test__last_run for the failures. Fix the code, not the test, unless the test is wrong -- and
say which. Rebuild and rerun until they pass, at most five rounds, then report what passed, what you
changed, and what still fails.
