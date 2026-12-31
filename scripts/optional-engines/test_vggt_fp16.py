import os
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import vggt_fp16


class TuringLauncherTest(unittest.TestCase):
    def test_native_precision_is_explicit_and_a_device_change_stops_the_job(self):
        model = SimpleNamespace(_amp_dtype=lambda: "bf16")
        torch = SimpleNamespace(cuda=SimpleNamespace(get_device_capability=Mock(return_value=(7, 5))),
                                float16="fp16")
        modules = {"torch": torch, "vggtmu": SimpleNamespace(model=model), "vggtmu.model": model}
        job = dict(offline=Mock(), ENGINE=Path("engine"), checked=Mock(return_value=Path("model")),
                   read_request=Mock(return_value=("vggt-mu",)), extended_import_path=str, execute=Mock())
        with patch.dict(sys.modules, modules), patch.dict(os.environ), patch.object(sys, "path", sys.path.copy()), \
                patch.object(sys, "addaudithook") as hook, patch("runpy.run_path", return_value=job):
            vggt_fp16.main("adapter", "request")
            hook.assert_called_once_with(job["offline"])
            self.assertEqual(model._amp_dtype(), torch.float16)
            torch.cuda.get_device_capability.return_value = (8, 6)
            with self.assertRaisesRegex(RuntimeError, "GPU changed"):
                vggt_fp16.main("adapter", "request")
            job["execute"].assert_called_once_with("vggt-mu")
