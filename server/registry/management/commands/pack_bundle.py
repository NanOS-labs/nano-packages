import io, os, zipfile
from django.core.files.base import ContentFile
from django.core.management.base import BaseCommand
from registry.models import Package, Release


class Command(BaseCommand):
    help = "Pack a directory into a STORE zip and create a Release."

    def add_arguments(self, p):
        # Django's BaseCommand already adds --version (prints Django version).
        # Remove it so we can reuse the flag for the package version.
        for action in list(p._actions):
            if "--version" in getattr(action, "option_strings", []):
                p._actions.remove(action)
                for opt in action.option_strings:
                    p._option_string_actions.pop(opt, None)
                break

        p.add_argument("directory")
        p.add_argument("--name", required=True)
        p.add_argument("--version", required=True)
        p.add_argument("--kind", default="app", choices=["app", "sys", "lib"])
        p.add_argument("--summary", default="")
        p.add_argument("--deps", default="", help="comma-separated package names")

    def handle(self, *a, **o):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
            root = o["directory"]
            for dirpath, _, files in os.walk(root):
                for fn in sorted(files):
                    full = os.path.join(dirpath, fn)
                    z.write(full, os.path.relpath(full, root))
        deps = [d for d in o["deps"].split(",") if d]
        pkg, _ = Package.objects.update_or_create(
            name=o["name"], defaults={"kind": o["kind"], "summary": o["summary"]})
        rel = Release(package=pkg, version=o["version"], deps=deps)
        rel.archive.save(f"{o['name']}-{o['version']}.zip", ContentFile(buf.getvalue()))
        self.stdout.write(self.style.SUCCESS(
            f"packed {pkg.name}@{rel.version} ({rel.size} bytes, sha256={rel.sha256[:12]})"))
