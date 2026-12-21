import unittest
import os
import tempfile
from pathlib import Path
from unittest.mock import patch
from types import SimpleNamespace

from pyocd_progress import install, install_transfer, READ_CHUNK


class ProgressAdapterTests(unittest.TestCase):
    def test_transfer_checks_every_byte_and_always_programs_repair(self):
        expected = bytes(READ_CHUNK) + b"\xff"
        for filename, full, last, writes in [
            ("payload.bin", "0", 255, 0),
            ("payload.bin", "0", 254, 1),
            ("payload.bin", "1", 255, 1),
            ("repair.bin", "0", 255, 1),
        ]:
            memory = bytearray(expected)
            memory[-1] = last

            class Load:
                addr = 0x08200000
                context = None
                count = 0

                def execute(self):
                    self.count += 1
                    memory[:] = expected

            class Save:
                def __init__(self, context):
                    self.context = context

                def execute(self):
                    offset = self.addr - Load.addr
                    Path(self.filename).write_bytes(memory[offset:offset + self.count])

            install_transfer(Load, Save, lambda *_: None)
            with tempfile.TemporaryDirectory() as directory, patch.dict(
                os.environ, TYUTOOL_GD32_SWD_FULL=full
            ):
                cwd = os.getcwd()
                try:
                    os.chdir(directory)
                    Path(filename).write_bytes(expected)
                    load = Load()
                    load.filename = filename
                    load.execute()
                    self.assertEqual(load.count, writes)
                    self.assertEqual(Path("readback.bin").read_bytes(), expected)
                finally:
                    os.chdir(cwd)

    def make_classes(self):
        class Builder:
            def erase(self, **kwargs):
                for value in [0.0, 0.5, 1.0]:
                    kwargs["progress_cb"](value)
                return "erased"

            def program(self, **kwargs):
                for value in [0.0, 0.25, 0.75, 1.0]:
                    kwargs["progress_cb"](value)
                return "programmed"

        class Save:
            def execute(self):
                self.events.append("init")
                self.context.selected_ap.read_memory_block8(0x20000000, 4)
                data = self.context.selected_ap.read_memory_block8(self.addr, self.count)
                self.events.append("cleanup")
                return data

        return Builder, Save

    def test_flash_callbacks_preserve_original_progress_and_results(self):
        builder_type, save_type = self.make_classes()
        reports, original = [], []
        install(builder_type, save_type, lambda operation, fraction: reports.append((operation, fraction)))
        builder = builder_type()
        self.assertEqual(builder.erase(progress_cb=original.append), "erased")
        self.assertEqual(builder.program(progress_cb=original.append), "programmed")
        self.assertEqual(reports, [("erase", x) for x in [0, 0.5, 1]] + [("write", x) for x in [0, 0.25, 0.75, 1]])
        self.assertEqual(original, [value for _, value in reports])

    def test_readback_reports_completed_bytes_and_preserves_init_cleanup(self):
        builder_type, save_type = self.make_classes()
        reports, reads = [], []
        install(builder_type, save_type, lambda operation, fraction: reports.append((operation, fraction)))

        def read(address, size):
            reads.append((address, size))
            return [(address + i) % 256 for i in range(size)]

        ap = SimpleNamespace(read_memory_block8=read)
        save = save_type()
        save.context = SimpleNamespace(selected_ap=ap)
        save.addr, save.count, save.events = 0x08200000, READ_CHUNK * 2 + 7, []
        data = save.execute()
        self.assertEqual(data, [(save.addr + i) % 256 for i in range(save.count)])
        self.assertEqual(reads, [(0x20000000, 4), (save.addr, READ_CHUNK), (save.addr + READ_CHUNK, READ_CHUNK), (save.addr + READ_CHUNK * 2, 7)])
        self.assertEqual(reports, [("verify", 0), ("verify", READ_CHUNK / save.count), ("verify", READ_CHUNK * 2 / save.count), ("verify", 1)])
        self.assertEqual(save.events, ["init", "cleanup"])
        self.assertIs(ap.read_memory_block8, read)

    def test_incomplete_read_fails_and_restores_original_ap(self):
        builder_type, save_type = self.make_classes()
        install(builder_type, save_type, lambda *_: None)
        read = lambda address, size: []
        ap = SimpleNamespace(read_memory_block8=read)
        save = save_type()
        save.context = SimpleNamespace(selected_ap=ap)
        save.addr, save.count, save.events = 0, 4, []
        with self.assertRaisesRegex(RuntimeError, "incomplete block"):
            save.execute()
        self.assertIs(ap.read_memory_block8, read)


if __name__ == "__main__":
    unittest.main()
