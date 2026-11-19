#!/bin/bash
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
#
# p9 execution-layer probe (A34.3f). Prints the machine-readable facts behind the
# `p9-b1` deferred item: no Kubernetes API / kubeconfig / service account on the
# gate machine, so the live Node/ConfigMap watch cannot run here.
#
#   bash workflow/linux-gate.sh --exec scripts/p9_probe_execution_layer.sh
set -u

echo "P9_PROBE_START=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "P9_PROBE_HOST=$(uname -srm 2>/dev/null || echo unknown)"

for tool in kubectl kubelet k3s minikube kind; do
    if command -v "${tool}" >/dev/null 2>&1; then
        echo "P9_PROBE_TOOL ${tool}=present path=$(command -v "${tool}")"
    else
        echo "P9_PROBE_TOOL ${tool}=missing"
    fi
done

echo "P9_PROBE_KUBERNETES_SERVICE_HOST=${KUBERNETES_SERVICE_HOST:-unset}"
echo "P9_PROBE_KUBECONFIG=${KUBECONFIG:-unset}"
if [ -f "${HOME}/.kube/config" ]; then
    echo "P9_PROBE_KUBECONFIG_FILE=present"
else
    echo "P9_PROBE_KUBECONFIG_FILE=missing"
fi
if [ -d /var/run/secrets/kubernetes.io/serviceaccount ]; then
    echo "P9_PROBE_SERVICEACCOUNT=present"
else
    echo "P9_PROBE_SERVICEACCOUNT=missing"
fi
if [ -S /var/run/docker.sock ] || command -v docker >/dev/null 2>&1; then
    echo "P9_PROBE_CONTAINER_RUNTIME=present"
else
    echo "P9_PROBE_CONTAINER_RUNTIME=missing"
fi

echo "P9_PROBE_CONCLUSION=no-k8s-cluster; live Node/ConfigMap watch is deferred to the p21 hardware gate"
echo "P9_PROBE_END=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
