"""Host-side launcher for the pinned VGGT-μ adapter on Turing only.

Torch 2.8 counts emulated bfloat16 in its default probe. Override only the
model's autocast dtype, not the global Torch probe or any installation file.
"""
import os
import runpy
import sys


def main(adapter, request):
    job = runpy.run_path(adapter)
    sys.addaudithook(job["offline"])
    os.environ["TORCH_FORCE_WEIGHTS_ONLY_LOAD"] = "1"
    os.environ.pop("TORCH_FORCE_NO_WEIGHTS_ONLY_LOAD", None)
    args = job["read_request"](request)
    if args[0] != "vggt-mu":
        raise ValueError("Expected a VGGT-Mu request")
    src = job["checked"](job["ENGINE"] / "upstream" / "src", directory=True)
    sys.path.append(str(src))
    sys.path[:] = [job["extended_import_path"](p) for p in sys.path]
    import torch
    import vggtmu.model as model
    if torch.cuda.get_device_capability() != (7, 5):
        raise RuntimeError("Selected GPU changed before inference")
    model._amp_dtype = lambda: torch.float16
    job["execute"](*args)


if __name__ == "__main__":
    main(*sys.argv[1:])
