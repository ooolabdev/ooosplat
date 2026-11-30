# Offline inference resources

The installer build prepares `bundle/` from `../inference-runtime.json`.
Model weights and native runtime files are generated resources and are not
committed. Ordinary source builds do not need to download the model.
