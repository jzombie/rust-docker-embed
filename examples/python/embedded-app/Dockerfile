# syntax=docker/dockerfile:1

# Export stage: copy the app script to /, the root docker-embed exports.
# The interpreter is the python-interpreter-service's own embedded
# container build; this example embeds only the app code.
FROM scratch AS export
COPY app.py /app.py
