"""
PyTorch Imitator & Translator architectures modeled after NetEase Fuxi's
'Face-to-Parameter Translation for Game Character Auto-Creation' (MeInGame).
"""

import torch
import torch.nn as nn
from facenet_pytorch import InceptionResnetV1

SLIDER_IDS = [
    "faceWidth",
    "faceLength",
    "jawWidth",
    "chinHeight",
    "chinWidth",
    "cheekboneWidth",
    "cheekboneHeight",
    "eyeSize",
    "eyeSpacing",
    "eyeTilt",
    "eyeHeight",
    "browHeight",
    "browArch",
    "browTilt",
    "noseLength",
    "noseWidth",
    "noseBridge",
    "noseTipHeight",
    "mouthWidth",
    "lipThickness",
    "mouthHeight",
    "mouthCornerTilt",
]


class Imitator(nn.Module):
    """Differentiable game-engine proxy: slider vector [-1, 1]^N -> 256x256 RGB image."""

    def __init__(self, num_params: int = len(SLIDER_IDS)):
        super().__init__()
        self.fc = nn.Sequential(
            nn.Linear(num_params, 256),
            nn.LeakyReLU(0.2, inplace=True),
            nn.Linear(256, 512 * 4 * 4),
            nn.LeakyReLU(0.2, inplace=True),
        )

        def up_block(in_c: int, out_c: int) -> nn.Sequential:
            return nn.Sequential(
                nn.Upsample(scale_factor=2, mode="bilinear", align_corners=False),
                nn.Conv2d(in_c, out_c, kernel_size=3, padding=1, bias=False),
                nn.BatchNorm2d(out_c),
                nn.LeakyReLU(0.2, inplace=True),
                nn.Conv2d(out_c, out_c, kernel_size=3, padding=1, bias=False),
                nn.BatchNorm2d(out_c),
                nn.LeakyReLU(0.2, inplace=True),
            )

        self.decoder = nn.Sequential(
            up_block(512, 512),  # 8x8
            up_block(512, 256),  # 16x16
            up_block(256, 128),  # 32x32
            up_block(128, 64),   # 64x64
            up_block(64, 32),    # 128x128
            up_block(32, 16),    # 256x256
            nn.Conv2d(16, 3, kernel_size=3, padding=1),
            nn.Sigmoid(),
        )

    def forward(self, params: torch.Tensor) -> torch.Tensor:
        x = self.fc(params).view(-1, 512, 4, 4)
        return self.decoder(x)


class Translator(nn.Module):
    """Single-pass Face-to-Parameter translator: 160x160/256x256 RGB -> slider vector [-1, 1]^N."""

    def __init__(self, num_params: int = len(SLIDER_IDS), pretrained: bool = True):
        super().__init__()
        self.backbone = InceptionResnetV1(
            pretrained="vggface2" if pretrained else None,
            classify=False,
        )
        self.head = nn.Sequential(
            nn.Linear(512, 256),
            nn.LayerNorm(256),
            nn.GELU(),
            nn.Dropout(0.15),
            nn.Linear(256, num_params),
            nn.Tanh(),
        )

    def forward(self, img_256: torch.Tensor) -> torch.Tensor:
        # InceptionResnetV1 expects 160x160 normalized to [-1, 1]
        x = nn.functional.interpolate(img_256, size=(160, 160), mode="bilinear", align_corners=False)
        x = x * 2.0 - 1.0
        emb = self.backbone(x)
        return self.head(emb)
