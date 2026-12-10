# Bug fixes

For every bug fix in this workspace, keep a regression test with the fix.

1. Before changing production code, add or extend a test that reproduces the bug and asserts the intended observable behavior.
2. Run the test against the unfixed code. Confirm the assertion fails because of the reported bug. If it passes or fails for another reason, correct the reproduction first.
3. Fix the bug and rerun the same test with the same expectation. Confirm it passes, then run `cargo test --workspace --locked`.
4. In the change summary, name the regression test and describe the failure before the fix and the passing result afterward.
