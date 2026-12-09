FROM python@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016
COPY proxy_v2.py security_guard.py workspace_server.py /app/
COPY public_page.py runtime_config.py provider.py maintenance.py /app/
COPY static /app/static
ENV PYTHONDONTWRITEBYTECODE=1
USER 65534:65534
CMD ["python", "-I", "/app/proxy_v2.py"]
