# syntax=docker/dockerfile:1.4
#
# Self-contained Dockerfile for mindie-motor-vllm:3.0.0b1-800I-A3-py3.11-openEuler24.03-lts
#
# Base image: quay.nju.edu.cn/ascend/vllm-ascend:deepseekv4-a3-openeuler
# Target platform: linux/arm64, linux/amd64
# Source repo: https://gitcode.com/Ascend/MindIE-PyMotor.git
# Source branch: v3.0.0.beta.1
# Source commit: 51c1e0819caa55ddef7cf58158fb3043cf9a1c34
#
# Build (no local source required):
#   docker build --network=host \
#       --platform=linux/arm64 \
#       -t mindie-motor-vllm:3.0.0b1-800I-A3-py3.11-openEuler24.03-lts \
#       -f Dockerfile \
#       .

FROM quay.nju.edu.cn/ascend/vllm-ascend:deepseekv4-a3-openeuler

ARG IMAGE_VERSION=3.0.0b1
ARG PIP_INDEX_URL=https://repo.huaweicloud.com/repository/pypi/simple
ARG PIP_TRUSTED_HOST=repo.huaweicloud.com

ENV PIP_INDEX_URL=${PIP_INDEX_URL} \
    PIP_TRUSTED_HOST=${PIP_TRUSTED_HOST} \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    PYTHONDONTWRITEBYTECODE=1

# p22 cutover (PLAN §p22 细节): the image never clones the repository and never
# runs build.sh. The pre-built pure-data wheel is the only payload; its
# data_files (share/motor) are copied to /opt/motor for runtime templates.
COPY dist/motor-*.whl /tmp/motor-dist/
# examples/features (A35 scope-residual) is not built in-image anymore; pass a
# prebuilt wheel through this build-arg when the image needs the reporter.
ARG CCAE_REPORTER_WHEEL=""
RUN set -eux; \
    pip install --no-cache-dir --force-reinstall /tmp/motor-dist/motor-*.whl; \
    SHARE="$(python3 -c 'import sys; print(sys.prefix + "/share/motor")')"; \
    if [ -d "$SHARE" ]; then mkdir -p /opt/motor; cp -a "$SHARE"/. /opt/motor/; fi; \
    if [ -n "${CCAE_REPORTER_WHEEL}" ]; then \
        pip install --no-cache-dir --force-reinstall "${CCAE_REPORTER_WHEEL}"; \
    fi; \
    rm -rf /tmp/motor-dist

WORKDIR /workspace

RUN printf '%s\n' \
    "Version: ${IMAGE_VERSION}" \
    "Container image Copyright (c) 2026, Huawei Technologies Co., Ltd. All rights reserved." \
    "This container image and its contents are governed by the Huawei Container License Agreement (\"License\"). By pulling and using the container, you accept the terms and conditions of this License." \
    "A copy of this License is made available in this container at: https://www.hiascend.com/en/legal/ascendhub-download" \
    "Note: You agree and undertake that when using Huawei or third-party software in this image, you will comply with the license agreement of the corresponding Huawei or third-party software." \
    > /workspace/agreement.txt

RUN <<'EOF' install -m 755 /dev/stdin /usr/local/bin/docker-entrypoint.sh
#!/bin/bash
set -e

# Ascend env scripts exist only inside the runtime image; use source=/dev/null
# so ShellCheck does not require those paths at lint time.
load_env_script() {
    local script="$1"
    if [ -f "$script" ]; then
        # shellcheck source=/dev/null
        . "$script"
    fi
}

cat /workspace/agreement.txt

load_env_script /usr/local/Ascend/ascend-toolkit/set_env.sh

shopt -s nullglob
for set_env in /usr/local/Ascend/cann-*/share/info/ascendnpu-ir/bin/set_env.sh; do
    load_env_script "$set_env"
    break
done

load_env_script /usr/local/Ascend/nnal/atb/set_env.sh

exec "$@"
EOF

# Create an unprivileged runtime identity after image setup and build steps.
RUN set -eux; useradd --system --create-home --shell /bin/bash motor; chown motor:motor /workspace

ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
CMD ["/bin/bash"]

USER motor
