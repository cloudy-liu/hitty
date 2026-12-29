# Current product screenshots

Captured on December 29, 2026. Both READMEs share four native Windows
screenshots. The documentation homepage uses byte-identical copies of the
light and dark workspace images.

The comparison uses the application revision from the previous README
(`0a9dedc`) and the v0.5.9 release candidate (`10f4d80`). Both ran with the
same updated sample repository, project logo, controlled agent states and
isolated settings at 1380 x 760 logical pixels and 200% Windows display scale.
The current sidebar puts status beside each session title and the agent icon
on the branch line. The Markdown scenes highlight the active Outline entry.
The source and local HTML scenes show Files.

Reproduce with:

```sh
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/prepare-readme-captures.py <new-temporary-scene-directory>
```

Launch each scene with `hitty-app --config-dir <isolated-directory>
--document-visual <scene.json>`, wait for its readiness record, then run
`scripts/capture-native-window.ps1 -ProcId <pid> -Out <image.png> -MoveTo "1,1"`.
Use the current scene generator for both builds. Inspect the full-resolution
captures and compare their settings and SHA-256 hashes against the
[before records](images/readme-current/before-captures.json) and
[after records](../../assets/screenshots/hitty/captures.json).

## Native comparison

| Before | After |
| --- | --- |
| <a href="images/readme-current/before-workspace-light.png"><img src="images/readme-current/before-workspace-light.png" alt="Light workspace before" width="360"></a> | <a href="images/readme-current/after-workspace-light.png"><img src="images/readme-current/after-workspace-light.png" alt="Light workspace after" width="360"></a> |
| <a href="images/readme-current/before-workspace-dark.png"><img src="images/readme-current/before-workspace-dark.png" alt="Dark workspace before" width="360"></a> | <a href="images/readme-current/after-workspace-dark.png"><img src="images/readme-current/after-workspace-dark.png" alt="Dark workspace after" width="360"></a> |
| <a href="images/readme-current/before-editor-light.png"><img src="images/readme-current/before-editor-light.png" alt="Source editor before" width="360"></a> | <a href="images/readme-current/after-editor-light.png"><img src="images/readme-current/after-editor-light.png" alt="Source editor after" width="360"></a> |
| <a href="images/readme-current/before-html-preview-light.png"><img src="images/readme-current/before-html-preview-light.png" alt="Local HTML before" width="360"></a> | <a href="images/readme-current/after-html-preview-light.png"><img src="images/readme-current/after-html-preview-light.png" alt="Local HTML after" width="360"></a> |
