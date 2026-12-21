"""Progress adapter for pinned pyOCD 0.46.0; preserves its flash and save commands."""
import json
import os
import sys
from pathlib import Path

READ_CHUNK = 64 * 1024


def install(builder_type, savemem_type, report):
    def wrap(operation, original):
        def execute(self, *args, **kwargs):
            callback = kwargs.get("progress_cb")

            def progress(amount):
                report(operation, amount)
                if callback is not None:
                    callback(amount)

            kwargs["progress_cb"] = progress
            return original(self, *args, **kwargs)

        return execute

    builder_type.erase = wrap("erase", builder_type.erase)
    builder_type.program = wrap("write", builder_type.program)
    original_save = savemem_type.execute

    def save(self):
        ap = self.context.selected_ap
        original_read = ap.read_memory_block8

        def read(address, count):
            # Flash initialization may also read RAM; report only the requested save range.
            if address != self.addr or count != self.count:
                return original_read(address, count)
            data = []
            report("verify", 0.0)
            for offset in range(0, count, READ_CHUNK):
                size = min(READ_CHUNK, count - offset)
                block = original_read(address + offset, size)
                if len(block) != size:
                    raise RuntimeError("SWD readback returned an incomplete block")
                data.extend(block)
                report("verify", (offset + size) / count)
            return data

        ap.read_memory_block8 = read
        try:
            return original_save(self)
        finally:
            ap.read_memory_block8 = original_read

    savemem_type.execute = save


def install_transfer(load_type, save_type, report):
    original_load = load_type.execute
    original_save = save_type.execute

    def load(self):
        expected = Path(self.filename).read_bytes()
        save = save_type(self.context)
        if self.filename == "payload.bin" and os.getenv("TYUTOOL_GD32_SWD_FULL") != "1":
            # Use the unwrapped save for each block to preserve flash init/cleanup.
            check = Path("check.bin")
            observed = bytearray()
            report("verify", 0)
            for offset in range(0, len(expected), READ_CHUNK):
                save.addr = self.addr + offset
                save.count = min(READ_CHUNK, len(expected) - offset)
                save.filename = str(check)
                original_save(save)
                block = check.read_bytes()
                check.unlink()
                if len(block) != save.count:
                    raise RuntimeError("Incomplete SWD comparison")
                if block != expected[offset:offset + save.count]:
                    break
                observed.extend(block)
                report("verify", len(observed) / len(expected))
            else:
                Path("readback.bin").write_bytes(observed)
                return

        original_load(self)
        save.addr, save.count, save.filename = self.addr, len(expected), "readback.bin"
        save.execute()

    load_type.execute = load


def main():
    from pyocd.__main__ import PyOCDTool
    from pyocd.flash.builder import FlashBuilder
    from pyocd.commands.commands import LoadCommand, SavememCommand

    with open(os.environ["TYUTOOL_SWD_PROGRESS_FILE"], "a", encoding="utf-8", buffering=1) as output:
        previous = None

        def report(operation, amount):
            nonlocal previous
            update = (operation, max(0, min(100, int(amount * 100))))
            if update != previous:
                output.write(json.dumps({"operation": update[0], "percent": update[1]}) + "\n")
                previous = update

        install_transfer(LoadCommand, SavememCommand, report)
        install(FlashBuilder, SavememCommand, report)
        return PyOCDTool().run(sys.argv[1:])


if __name__ == "__main__":
    sys.exit(main())
