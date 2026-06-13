import hashlib
from django.db import models

KINDS = [("app", "app"), ("sys", "sys"), ("lib", "lib")]


class Package(models.Model):
    name = models.SlugField(unique=True)
    kind = models.CharField(max_length=8, choices=KINDS, default="app")
    summary = models.CharField(max_length=200, blank=True)

    def latest(self):
        return self.releases.order_by("-created_at", "-id").first()

    def __str__(self):
        return self.name


class Release(models.Model):
    package = models.ForeignKey(Package, related_name="releases", on_delete=models.CASCADE)
    version = models.CharField(max_length=40)
    archive = models.FileField(upload_to="packages/")
    sha256 = models.CharField(max_length=64, blank=True)
    size = models.PositiveIntegerField(default=0)
    deps = models.JSONField(default=list, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        unique_together = [("package", "version")]

    def save(self, *args, **kwargs):
        if self.archive:            # skip hashing until a file is attached
            self.archive.open("rb")
            data = self.archive.read()
            self.sha256 = hashlib.sha256(data).hexdigest()
            self.size = len(data)
            self.archive.seek(0)
        super().save(*args, **kwargs)

    def __str__(self):
        return f"{self.package.name}@{self.version}"
