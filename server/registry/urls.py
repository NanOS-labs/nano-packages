from django.urls import path
from .views import PackageDetail, ReleaseDetail

urlpatterns = [
    path("packages/<slug:name>/", PackageDetail.as_view()),
    path("packages/<slug:name>/<str:version>/", ReleaseDetail.as_view()),
]
