import unittest

from check_release import FILES, verify


class ReleaseCheck(unittest.TestCase):
    def setUp(self):
        self.files = {name: str(i) * 64 for i, name in enumerate(sorted(FILES))}
        assets = [{"name": name, "digest": "sha256:" + h, "state": "uploaded", "size": 1}
                  for name, h in self.files.items()]
        assets.append({"name": "SHA256SUMS.txt", "state": "uploaded", "size": 1})
        table = [f"| `{n}` | `{h}` | [0 of 60 flagged](https://www.virustotal.com/gui/file/{h}) |"
                 for n, h in self.files.items()]
        self.release = dict(draft=True, tag_name="v1", target_commitish="commit", assets=assets,
                            body="\n".join(["<!-- release-scan:start -->", *table, "<!-- release-scan:end -->"]))

    def check(self):
        verify(self.release, "v1", "commit", self.files)

    def test_complete(self):
        self.check()

    def test_incomplete_or_flagged(self):
        body = self.release["body"]
        for replacement in ("1 of 60 flagged", "0 of 0 flagged", "scan pending", "not scanned"):
            with self.subTest(result=replacement), self.assertRaises(ValueError):
                self.release["body"] = body.replace("0 of 60 flagged", replacement, 1)
                self.check()

    def test_missing_or_changed_assets(self):
        self.release["assets"][1]["digest"] = "sha256:" + "a" * 64
        with self.assertRaises(ValueError):
            self.check()
        self.release["assets"].pop(1)
        with self.assertRaises(ValueError):
            self.check()

    def test_wrong_target(self):
        self.release["target_commitish"] = "another"
        with self.assertRaises(ValueError):
            self.check()


if __name__ == "__main__":
    unittest.main()
