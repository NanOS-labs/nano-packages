from rest_framework.generics import RetrieveAPIView
from rest_framework.exceptions import NotFound
from .models import Package, Release
from .serializers import PackageSerializer, ReleaseSerializer


class PackageDetail(RetrieveAPIView):
    serializer_class = PackageSerializer
    lookup_field = "name"
    queryset = Package.objects.all()


class ReleaseDetail(RetrieveAPIView):
    serializer_class = ReleaseSerializer

    def get_object(self):
        try:
            pkg = Package.objects.get(name=self.kwargs["name"])
            return pkg.releases.get(version=self.kwargs["version"])
        except (Package.DoesNotExist, Release.DoesNotExist):
            raise NotFound()
