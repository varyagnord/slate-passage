"""Opt-in synthetic RED test. One VM, no production database, no deployment."""
import argparse
import io
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def fixture():
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w") as package:
        package.writestr(
            "upload/admin/controller/extension/module/qa_test.php",
            """<?php
class ControllerExtensionModuleQaTest extends Controller {
 public function index() {
 $this->response->setOutput($this->load->controller('common/header').'<main>QA</main>'.$this->load->controller('common/footer'));
 }
}
""",
        )
        package.writestr(
            "upload/admin/language/en-gb/extension/module/qa_test.php",
            "<?php $_['heading_title']='QA Test';",
        )
    return stream.getvalue()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run-guest", action="store_true", required=True)
    sys.path.insert(0, str(ROOT / "lab"))
    parser.parse_args()
    from worker import invoke

    receipt, screens = invoke("3", "qa-test", fixture(), profile="generic_ocmod")
    if not receipt["passed"] or receipt["evidence_tier"] != "generic_smoke":
        sys.exit(f"Failed at {receipt.get('phase')}: {receipt.get('reason')}")
    if not {"settings.png", "product.png", "storefront.png"} <= screens.keys():
        sys.exit("Incomplete evidence")
    print(receipt["cms"], receipt["php"], receipt["network_isolation"], *receipt["steps"], sep="\n")
