from django.contrib import admin
from .models import Package, Release


class ReleaseInline(admin.TabularInline):
    model = Release
    extra = 1
    readonly_fields = ("sha256", "size", "created_at")


@admin.register(Package)
class PackageAdmin(admin.ModelAdmin):
    list_display = ("name", "kind", "summary")
    inlines = [ReleaseInline]


@admin.register(Release)
class ReleaseAdmin(admin.ModelAdmin):
    list_display = ("package", "version", "size", "sha256", "created_at")
    readonly_fields = ("sha256", "size", "created_at")
