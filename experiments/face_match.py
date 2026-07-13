#!/usr/bin/env python3
"""face_match.py — cross-platform FACE verification (insightface buffalo_l embeddings).

Compares his avatars (IG real photo · GitHub · tenra headshot) by face embedding cosine similarity.
Two purposes:
  1) a real face_match signal that a same-face across platforms is the same human (promotes tiers);
  2) test the C2PA suspicion: does the tenra 'headshot' (flagged possibly-AI) actually match his real
     IG photo? Low similarity supports the AI-generated/edited hypothesis. Honest raw cosines reported.
"""
import json, pathlib, itertools, numpy as np
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

FACES = pathlib.Path("/tmp/subject_faces")
THR = 0.35  # buffalo_l normed-embedding cosine; >~0.35 = same person (report raw regardless)


def main():
    import cv2, insightface
    app = insightface.app.FaceAnalysis(name="buffalo_l", providers=["CPUExecutionProvider"])
    app.prepare(ctx_id=-1, det_size=(640, 640))

    def embed(p):
        img = cv2.imread(str(p))
        if img is None:
            return None
        faces = app.get(img)
        if not faces:
            return None
        f = max(faces, key=lambda x: (x.bbox[2] - x.bbox[0]) * (x.bbox[3] - x.bbox[1]))
        return f.normed_embedding

    with ExperimentRun("face_match", "F_MEDIA_CORPUS", "subject", auth_mode="anonymous") as run:
        embs = {}
        for name in ("ig", "github", "tenra"):
            p = FACES / f"{name}.jpg"
            e = embed(p) if p.exists() else None
            embs[name] = e
            run.fact(f"face_detected:{name}", (e is not None), tier=REPORTED)
        present = [k for k, v in embs.items() if v is not None]
        for a, b in itertools.combinations(present, 2):
            sim = float(np.dot(embs[a], embs[b]))
            run.fact(f"face_cosine:{a}-{b}", round(sim, 3), tier=REPORTED)
            run.decision(f"face {a} vs {b}", "same_person" if sim >= THR else "different_or_uncertain",
                         f"cosine={sim:.3f} (thr {THR})", signals=["face_match"] if sim >= THR else [])
            if sim >= THR and "tenra" not in (a, b):
                # two REAL photos match -> strong cross-platform identity confirmation
                run.account("instagram", "https://www.instagram.com/example_user/", handle="example_user",
                            tier=VERIFIED, corroboration=["face_match", "name_match"], source_category="social")
        if embs.get("tenra") is not None and embs.get("ig") is not None:
            sim = float(np.dot(embs["tenra"], embs["ig"]))
            verdict = "YES — headshot matches his real IG face" if sim >= THR else "NO/UNCERTAIN — supports the C2PA AI-generated/edited suspicion"
            run.fact("headshot_is_really_him", f"cosine {sim:.3f} -> {verdict}", tier=REPORTED)
        elif embs.get("tenra") is None:
            run.unavailable("face:tenra", "no_face_detected_in_headshot")
        print(json.dumps({"run_id": run.run_id, "detected": present, **run.metrics()}, indent=2))


if __name__ == "__main__":
    main()
