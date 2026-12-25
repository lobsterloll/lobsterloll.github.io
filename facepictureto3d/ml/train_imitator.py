"""
Step 1: Train the differentiable Imitator on (slider_params, rendered_face_image) pairs.
Expects --data-dir containing:
  - params.npy  (shape [N, 22], float32 in [-1, 1])
  - images/     (00000.png, 00001.png, ... matching params.npy rows)
"""

import argparse
from pathlib import Path

import numpy as np
from PIL import Image
import torch
import torch.nn as nn
from torch.utils.data import Dataset, DataLoader

from models import Imitator, SLIDER_IDS


class EngineRenderDataset(Dataset):
    def __init__(self, data_dir: Path, img_size: int = 256):
        self.params = np.load(data_dir / "params.npy").astype(np.float32)
        self.img_dir = data_dir / "images"
        self.img_size = img_size

    def __len__(self) -> int:
        return len(self.params)

    def __getitem__(self, idx: int):
        img_path = self.img_dir / f"{idx:05d}.png"
        img = Image.open(img_path).convert("RGB").resize((self.img_size, self.img_size))
        arr = np.asarray(img, dtype=np.float32) / 255.0
        tensor = torch.from_numpy(arr).permute(2, 0, 1)
        return torch.from_numpy(self.params[idx]), tensor


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=Path("checkpoints/imitator.pt"))
    parser.add_argument("--epochs", type=int, default=40)
    parser.add_argument("--batch-size", type=int, default=32)
    parser.add_argument("--lr", type=float, default=2e-4)
    args = parser.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    dataset = EngineRenderDataset(args.data_dir)
    loader = DataLoader(dataset, batch_size=args.batch_size, shuffle=True, num_workers=4, pin_memory=True)

    model = Imitator(num_params=len(SLIDER_IDS)).to(device)
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=1e-4)
    l1 = nn.L1Loss()

    args.out.parent.mkdir(parents=True, exist_ok=True)
    for epoch in range(1, args.epochs + 1):
        model.train()
        total_loss = 0.0
        for params, target_img in loader:
            params, target_img = params.to(device), target_img.to(device)
            pred_img = model(params)
            loss = l1(pred_img, target_img)
            opt.zero_grad()
            loss.backward()
            opt.step()
            total_loss += loss.item() * len(params)

        avg_loss = total_loss / len(dataset)
        print(f"[Epoch {epoch:02d}/{args.epochs}] Imitator L1 Loss: {avg_loss:.4f}")

    torch.save(model.state_dict(), args.out)
    print(f"Saved Imitator checkpoint to {args.out}")


if __name__ == "__main__":
    main()
