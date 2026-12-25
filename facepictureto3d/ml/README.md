# GPU-Ready Face-to-Parameter Pipeline (MeInGame / WWM Architecture)

This directory contains the PyTorch **Imitator + Translator** pipeline modeled after NetEase Fuxi's *Face-to-Parameter Translation for Game Character Auto-Creation*.

## Setup on an NVIDIA GPU Machine

```bash
python -m venv .venv
source .venv/bin/activate  # or .venv\Scripts\activate on Windows
pip install -r ml/requirements.txt
```

## 1. Train the Imitator (Differentiable Engine Proxy)
Prepare a dataset directory with `params.npy` (shape `[N, 22]`, values in `[-1, 1]`) and `images/00000.png` ... rendered from your 3D head rig:

```bash
python ml/train_imitator.py --data-dir data/engine_renders --epochs 40
```

## 2. Train the Translator (Photo -> Sliders)
Point `--photos-dir` to a folder of aligned human portrait photos (e.g., FFHQ / CelebA-HQ):

```bash
python ml/train_translator.py --photos-dir data/portraits --imitator-ckpt checkpoints/imitator.pt --epochs 30
```

## 3. Run Inference Server
```bash
uvicorn ml.server:app --host 0.0.0.0 --port 8000
```
POST any portrait image to `http://localhost:8000/predict` to get the 22 slider values as JSON.
