# p22：`docker/mindie-motor-vllm/master/Dockerfile` 为 dev 镜像（scope-residual）

- 日期：2026-11-18
- owner：p22
- 关联：PLAN §p22 细节（`check_dockerfiles.py` 例外集合必须带可解析 decision）；
  `decisions/r97-p20-ccae-exempt.md`（ccae 的 scope-residual 先例）

## 事实

`capabilities/runtime-images.txt` 枚举 36 个发布镜像；`docker/**/Dockerfile` 另有
`docker/mindie-motor-vllm/master/Dockerfile`，它是开发/自举镜像（含 `git clone` + `bash build.sh`
的源码构建路径），不属于发布产物集合。

## 裁决

- `tools/deploy/check_dockerfiles.py` 以 `--allow-dev-image docker/mindie-motor-vllm/master/Dockerfile`
  显式豁免该文件，豁免理由即本 decision；脚本禁止隐式过滤，例外必须逐条可解析。
- 发布镜像集合（`capabilities/runtime-images.txt`）在 p22 必须安装预构建 `dist/motor-*.whl`，
  不得 `git clone` / `bash build.sh` / `COPY motor` / `COPY examples` / `pip install -e`。
- 若后续把 master 镜像转为发布镜像，需同一提交把它移入 `runtime-images.txt` 并删除本例外。

## 机检

```bash
python -I tools/deploy/check_dockerfiles.py --root docker/ \
  --runtime-images capabilities/runtime-images.txt \
  --allow-dev-image docker/mindie-motor-vllm/master/Dockerfile
```
