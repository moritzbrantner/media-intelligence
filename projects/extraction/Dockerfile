FROM python:3.15-slim@sha256:61aca6f3a67d6b3f77996c9fc0e370163fa6402857657f6de7f014ec681a66e9

WORKDIR /workspace

COPY projects/extraction /workspace/projects/extraction
COPY ops /workspace/ops

RUN pip install --no-cache-dir -e /workspace/projects/extraction

CMD ["python", "-m", "mi_extraction.transcription.mock_service"]

