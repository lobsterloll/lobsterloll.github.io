"""
Step 2: Train the Face-to-Parameter Translator using the frozen Imitator.
Minimizes identity cosine distance (via pretrained VGGFace2 InceptionResnetV1)
and facial edge/content loss between the real photo and Imitator(Translator(photo)).
"""

import argparse
from pathlib import Path

import numpy as np
from PIL import Image
import torch
import torch.nn.functional as F
from torch.utils.data import Dataset, DataLoader
from facenet_pytorch import InceptionResnetV1

from models import Imitator, Translator, SLIDER_IDS


class PortraitFolderDataset(Dataset):
    def __init__(self, img_dir: Path, img_size: int = 256):
        exts = {".jpg", ".jpeg", ".png", ".webp"}
        self.paths = [p for p in sorted(img_dir.rglob("*")) if p.suffix.lower() in exts]
        self.img_size = img_size
        if not self.paths:
            raise RuntimeError(f"No images found in {img_dir}")

    def __len__(self) -> int:
        return len(self.paths)

    def __getitem__(self, idx: int):
        img = Image.open(self.paths[idx]).convert("RGB").resize((self.img_size, self.img_size))
        arr = np.asarray(img, dtype=np.float32) / 255.0
        return torch.from_numpy(arr).permute(2, 0, 1)


def sobel_edges(x: torch.Tensor) -> torch.Tensor:
    gray = 0.299 * x[:, 0:1] + 0.587 * x[:, 1:2] + 0.114 * x[:, 2:3]
    kx = torch.tensor([[-1, 0, 1], [-2, 0, 2], [-1, 0, 1]], dtype=x.dtype, device=x.device).view(1, 1, 3, 3)
    ky = kx.transpose(2, 3)
    gx = F.conv2d(gray, kx, padding=1)
    gy = F.conv2d(gray, ky, padding=1)
    return torch.sqrt(gx * gx + gy * gy + 1e-6)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--photos-dir", type=Path, required=True)
    parser.add_argument("--imitator-ckpt", type=Path, default=Path("checkpoints/imitator.pt"))
    parser.add_argument("--out", type=Path, default=Path("checkpoints/translator.pt"))
    parser.add_argument("--epochs", type=int, default=30)
    parser.add_argument("--batch-size", type=int, default=16)
    parser.add_argument("--lr", type=float, default=1e-4)
    args = parser.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    dataset = PortraitFolderDataset(args.photos_dir)
    loader = DataLoader(dataset, batch_size=args.batch_size, shuffle=True, num_workers=4, pin_memory=True)

    imitator = Imitator(num_params=len(SLIDER_IDS)).to(device)
    imitator.load_state_dict(torch.load(args.imitator_ckpt, map_location=device))
    imitator.eval()
    for p in imitator.parameters():
        p.requires_grad_(False)

    id_net = InceptionResnetV1(pretrained="vggface2", classify=False).to(device).eval()
    for p in id_net.parameters():
        p.requires_grad_(False)

    translator = Translator(num_params=len(SLIDER_IDS), pretrained=True).to(device)
    opt = torch.optim.AdamW(translator.parameters(), lr=args.lr, weight_decay=1e-4)

    args.out.parent.mkdir(parents=True, exist_ok=True)
    for epoch in range(1, args.epochs + 1):
        translator.train()
        total_loss = 0.0
        for photo in loader:
            photo = photo.to(device)
            pred_params = translator(photo)
            rendered = imitator(pred_params)

            # Identity loss (cosine distance on 160x160 VGGFace2 embeddings)
            p_160 = F.interpolate(photo, size=(160, 160), mode="bilinear", align_corners=False) * 2.0 - 1.0
            r_160 = F.interpolate(rendered, size=(160, 160), mode="bilinear", align_corners=False) * 2.0 - 1.0
            with torch.no_grad():
                emb_photo = F.normalize(id_net(p_160), dim=1)
            emb_render = F.normalize(id_net(r_160), dim=1)
            id_loss = 1.0 - (emb_photo * emb_render).sum(dim=1).mean()

            # Facial structure / edge alignment loss + mild slider regularization
            edge_loss = F.l1_loss(sobel_edges(rendered), sobel_edges(photo))
            reg_loss = 0.01 * (pred_params ** 2).mean()

            loss = id_loss + 0.5 * edge_loss + reg_loss
            opt.zero_grad()
            loss.backward()
            opt.step()
            total_loss += loss.item() * len(photo)

        print(f"[Epoch {epoch:02d}/{args.epochs}] Translator Loss: {total_loss / len(dataset):.4f}")

    torch.save(translator.state_dict(), args.out)
    print(f"Saved Translator checkpoint to {args.out}")


if __name__ == "__main__":
    main()
