from rest_framework import serializers
from .models import Package, Release


class ReleaseSerializer(serializers.ModelSerializer):
    url = serializers.SerializerMethodField()

    class Meta:
        model = Release
        fields = ["version", "url", "sha256", "size", "deps"]

    def get_url(self, obj):
        request = self.context.get("request")
        url = obj.archive.url
        return request.build_absolute_uri(url) if request else url


class PackageSerializer(serializers.ModelSerializer):
    latest = serializers.SerializerMethodField()
    releases = ReleaseSerializer(many=True)

    class Meta:
        model = Package
        fields = ["name", "kind", "summary", "latest", "releases"]

    def get_latest(self, obj):
        latest = obj.latest()
        return latest.version if latest else None
