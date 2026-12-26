# SPDX-License-Identifier: MIT
FROM rust:1.82.0-bookworm

ENV DEBIAN_FRONTEND=noninteractive \
    CARGO_NET_OFFLINE=true \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1

RUN rustup component add clippy rustfmt \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        git \
        python3 \
        python3-pip \
        patch \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY environment/requirements.txt /opt/requirements.txt
RUN mkdir -p /opt/wheels \
    && python3 -m pip download --dest /opt/wheels -r /opt/requirements.txt \
    && python3 -m pip install --no-index --find-links=/opt/wheels --break-system-packages -r /opt/requirements.txt

WORKDIR /workspace
COPY environment/workspace/ /workspace/

RUN rm -rf /workspace/target \
    && git init -q \
    && git config user.name "NodenzaSolver" \
    && git config user.email "dev@nodenza.me" \
    && git add -A \
    && git commit -q -m "baseline: initial LSM-tree storage engine" \
    && cargo build --release --offline \
    && cargo clippy --all-targets --offline -- -D warnings

CMD ["/bin/bash"]
