# Pluggable per-org sandbox overlay image for Jarvis 4.
# Layers DE0CH/claude-env into /opt/aviary/org-env on top of the shared base sandbox image so supervisor
# loads personal skills and CLAUDE.md with zero boot-time network latency and full RAM-checkpoint compatibility.
# Orgs without `<org>/sandbox/Dockerfile` (YYC AI, Kam Yee) continue using the shared base image as-is.
ARG BASE_IMAGE
FROM ${BASE_IMAGE}

COPY --chown=root:root org-env /opt/aviary/org-env
