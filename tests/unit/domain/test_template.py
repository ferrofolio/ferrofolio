"""get_effective_field takes a field's candidates in the product order of the
field matrix, so its answer does not depend on the hash seed of the process."""

import os
import subprocess
import sys
from pathlib import Path

from domain.entity import Feature
from domain.global_position import ProductType
from domain.template import Template, get_effective_field
from domain.template_fields import TemplateFieldType
from domain.template_type import TemplateType


def _template(feature, products=None):
    return Template(
        id=None,
        name="t",
        feature=feature,
        type=TemplateType.IMPORT,
        fields=[],
        products=products,
    )


def test_the_first_product_of_the_matrix_gives_the_default():
    # ACCOUNT comes first among the position products and defaults to CHECKING.
    field = get_effective_field("type", None, None, _template(Feature.POSITION))
    assert field.type == TemplateFieldType.TEXT
    assert field.default_value == "CHECKING"


def test_the_order_the_template_names_its_products_in_does_not_matter():
    for products in (
        [ProductType.STOCK_ETF, ProductType.FUND],
        [ProductType.FUND, ProductType.STOCK_ETF],
    ):
        field = get_effective_field(
            "type", None, None, _template(Feature.POSITION, products)
        )
        # STOCK_ETF precedes FUND in the matrix.
        assert field.default_value == "STOCK"


def test_a_falsy_default_of_the_template_takes_the_first_candidates():
    field = get_effective_field("type", None, "", _template(Feature.POSITION))
    assert field.default_value == "CHECKING"
    field = get_effective_field("type", None, "ETF", _template(Feature.POSITION))
    assert field.default_value == "ETF"


def test_the_answer_does_not_depend_on_the_hash_seed():
    script = (
        "from domain.entity import Feature\n"
        "from domain.template import Template, get_effective_field\n"
        "from domain.template_type import TemplateType\n"
        "from domain.template_fields import TEMPLATE_FIELD_MATRIX\n"
        "names = sorted({f.field for g in TEMPLATE_FIELD_MATRIX.values()"
        " for fs in g.values() for f in fs})\n"
        "for feature in TEMPLATE_FIELD_MATRIX:\n"
        "    t = Template(id=None, name='t', feature=feature,"
        " type=TemplateType.IMPORT, fields=[], products=None)\n"
        "    for name in names:\n"
        "        print(feature, name, get_effective_field(name, None, None, t))\n"
    )
    backend = Path(__file__).resolve().parents[3] / "ferrofolio"
    outputs = set()
    for seed in ("0", "1", "2", "3"):
        environment = {**os.environ, "PYTHONHASHSEED": seed, "PYTHONPATH": str(backend)}
        outputs.add(
            subprocess.run(
                [sys.executable, "-c", script],
                env=environment,
                capture_output=True,
                text=True,
                check=True,
            ).stdout
        )
    assert len(outputs) == 1
