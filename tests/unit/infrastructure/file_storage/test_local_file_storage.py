from io import BytesIO

import pytest

from domain.file_upload import FileUpload
from infrastructure.file_storage.local_file_storage import LocalFileStorage


def _upload(name: str) -> FileUpload:
    return FileUpload(
        filename=name,
        content_type="application/octet-stream",
        content_length=3,
        data=BytesIO(b"abc"),
    )


@pytest.fixture
def storage(tmp_path):
    return LocalFileStorage(tmp_path / "uploads", "/static")


@pytest.mark.asyncio
async def test_delete_by_url_removes_a_file_below_the_upload_dir(storage):
    target = storage.upload_dir / "photos" / "a.bin"
    target.parent.mkdir(parents=True)
    target.write_bytes(b"x")

    assert await storage.delete_by_url("/static/photos/a.bin") is True
    assert not target.exists()


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "url",
    ["/static/../outside.bin", "/static/photos/../../outside.bin"],
)
async def test_delete_by_url_never_leaves_the_upload_dir(storage, tmp_path, url):
    outside = tmp_path / "outside.bin"
    outside.write_bytes(b"x")

    assert await storage.delete_by_url(url) is False
    assert outside.exists()


@pytest.mark.asyncio
async def test_delete_by_url_refuses_an_absolute_path(storage, tmp_path):
    outside = tmp_path / "outside.bin"
    outside.write_bytes(b"x")

    assert await storage.delete_by_url(str(outside)) is False
    assert outside.exists()


@pytest.mark.asyncio
async def test_delete_refuses_the_upload_dir_itself(storage):
    assert await storage.delete("") is False
    assert storage.upload_dir.is_dir()


@pytest.mark.asyncio
async def test_save_keeps_only_the_last_part_of_a_kept_name(storage, tmp_path):
    path = await storage.save(_upload("../../escape.bin"), "docs", keep_name=True)

    assert path == "docs/escape.bin"
    assert (storage.upload_dir / "docs" / "escape.bin").read_bytes() == b"abc"
    assert not (tmp_path / "escape.bin").exists()


@pytest.mark.asyncio
async def test_save_rejects_a_folder_outside_the_upload_dir(storage):
    with pytest.raises(ValueError):
        await storage.save(_upload("a.bin"), "../elsewhere")
