from pathlib import Path

from pypdf import PdfReader


def sample_images(page):
    result = []
    seen = set()

    def visit(resources):
        if not resources:
            return
        objects = resources.get_object().get("/XObject", {})
        for ref in objects.get_object().values() if hasattr(objects, "get_object") else objects.values():
            obj = ref.get_object()
            if id(obj) in seen:
                continue
            seen.add(id(obj))
            if obj.get("/Subtype") == "/Image":
                result.append((int(obj["/Width"]), int(obj["/Height"])))
            elif obj.get("/Subtype") == "/Form":
                visit(obj.get("/Resources"))
    visit(page.get("/Resources"))
    return result


def inspect_pdf(path: Path):
    if path.suffix.lower() != ".pdf":
        return {"name": path.name, "detail": "Page comparison is available for PDFs."}
    try:
        with path.open("rb") as stream:
            reader = PdfReader(stream, strict=False)
            count = len(reader.pages)
            samples = []
            for index in sorted({0, count // 2, count - 1}) if count else []:
                images = sample_images(reader.pages[index])
                if images:
                    width, height = max(images, key=lambda size: size[0] * size[1])
                    samples.append(f"p. {index + 1}: {width:,} × {height:,} px")
            return {"name": path.name, "pages": count, "samples": samples}
    except Exception as exc:
        return {"name": path.name, "detail": f"Could not inspect this PDF ({type(exc).__name__})."}
