"""
FastAPI inference server for the trained Face-to-Parameter Translator.
Run on your GPU machine: uvicorn ml.server:app --host 0.0.0.0 --port 8000
"""

from io import BytesIO
from pathlib import Path

import numpy as np
from PIL import Image
import torch
from fastapi import FastAPI, File, UploadFile
from fastapi.middleware.cors import CORSMiddleware

from ml.models import SLIDER_IDS, Translator

CKPT_PATH = Path("checkpoints/translator.pt")
DEVICE = torch.device("cuda" if torch.cuda.is_available() else "cpu")

app = FastAPI(title="FacePictureTo3D Translator API")
app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_methods=["*"],
    allow_headers=["*"],
)

model = Translator(num_params=len(SLIDER_IDS), pretrained=False).to(DEVICE)
if CKPT_PATH.exists():
    model.load_state_dict(torch.load(CKPT_PATH, map_location=DEVICE))
model.eval()


@app.post("/predict")
async def predict(file: UploadFile = File(...)):
    raw = await file.read()
    img = Image.open(BytesIO(raw)).convert("RGB").resize((256, 256))
    arr = np.asarray(img, dtype=np.float32) / 255.0
    tensor = torch.from_numpy(arr).permute(2, 0, 1).unsqueeze(0).to(DEVICE)

    with torch.no_grad():
        weights = model(tensor).squeeze(0).cpu().tolist()

    return {
        "device": str(DEVICE),
        "checkpointLoaded": CKPT_PATH.exists(),
        "params": {k: round(float(v), 3) for k, v in zip(SLIDER_IDS, weights)},
    }
