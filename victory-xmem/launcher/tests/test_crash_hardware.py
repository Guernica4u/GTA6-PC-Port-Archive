"""Regression coverage for AMD APU classification in crash diagnostics."""

import unittest

from victory_launcher.core.hardware import (
    DrmCardInfo, GpuArch, classify_amd_arch, select_primary_gpu,
)


class CrashHardwareTests(unittest.TestCase):
    def test_strix_ids(self):
        for device_id in ("0x150e", "0x1586"):
            with self.subTest(device_id=device_id):
                self.assertIs(classify_amd_arch(device_id), GpuArch.RDNA3)
                gpu = select_primary_gpu([DrmCardInfo("card0", "0x1002", device_id)])
                self.assertTrue(gpu.is_integrated)
                self.assertIs(gpu.arch, GpuArch.RDNA3)

    def test_model_fallback(self):
        for model in ("AMD Radeon 890M", "AMD Radeon 8060S", "Strix Halo"):
            with self.subTest(model=model):
                self.assertIs(classify_amd_arch("0x0000", model), GpuArch.RDNA3)

    def test_prefer_discrete_over_strix_halo(self):
        cards = [
            DrmCardInfo("card0", "0x1002", "0x1586", 32 * 1024**3),
            DrmCardInfo("card1", "0x1002", "0x7590", 16 * 1024**3),
        ]
        self.assertEqual(select_primary_gpu(cards).device_id, "0x7590")


if __name__ == "__main__":
    unittest.main()
