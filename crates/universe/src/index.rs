//! Index inversé pour kNN EXACT sur vecteurs creux TF-IDF.
//!
//! Remplace le balayage quadratique `O(n² · cosinus)` (où chaque cosinus
//! allouait et triait) par une accumulation `O(NNZ)` par requête : un document
//! ne compare que les candidats partageant au moins un token avec lui.
//!
//! **Sémantique : un voisin partage nécessairement au moins un token** (sim
//! > 0). L'ancien balayage à `min_sim = 0` remplissait le graphe de voisins
//! > sans aucun lien : en production les seuils sont > 0 (0.08 layout,
//! > 0.10 relations), le comportement est donc inchangé là où c'est utile.
//!
//! **Déterminisme** : les tokens de chaque requête sont parcourus par id
//! croissant et chaque posting list par document croissant — l'accumulation
//! flottante est donc bit-à-bit identique d'une exécution à l'autre, ce que
//! l'ordre d'insertion dans les HashMap ne garantit pas. Le tri final des
//! voisins départage les similitudes égales par id de document croissant
//! (mêmes règles de départage que l'ancien tri stable sur `j` croissant).
//!
//! **Parallélisme** : chaque document est indépendant → rayon par lots de
//! documents, chaque lot réutilisant ses buffers d'accumulation scratch.

use crate::SparseVec;
use rayon::prelude::*;

/// Index inversé sur un corpus de vecteurs creux.
pub struct SparseIndex {
    /// Entrées triées par token de chaque document : `docs[i] = [(token, w)]`.
    docs: Vec<Vec<(u32, f32)>>,
    /// Posting lists : `postings[token] = [(doc, w)]` en doc croissant.
    postings: Vec<Vec<(u32, f32)>>,
    /// Normes L2 précalculées (`norms[doc]`).
    norms: Vec<f32>,
}

impl SparseIndex {
    /// Construit l'index : `O(NNZ)` en temps et en mémoire (2×NNZ paires).
    pub fn build(vectors: &[SparseVec]) -> SparseIndex {
        Self::build_impl(vectors.iter(), vectors.len())
    }

    /// Variante par référence : évite de cloner les vecteurs creux du corpus
    /// quand l'appelant ne détient que des emprunts (ex. sous-ensemble d'amas).
    pub fn build_refs(vectors: &[&SparseVec]) -> SparseIndex {
        Self::build_impl(vectors.iter().copied(), vectors.len())
    }

    fn build_impl<'a>(iter: impl Iterator<Item = &'a SparseVec>, len: usize) -> SparseIndex {
        let mut postings: Vec<Vec<(u32, f32)>> = Vec::new();
        let mut docs: Vec<Vec<(u32, f32)>> = Vec::with_capacity(len);
        let mut norms = Vec::with_capacity(len);
        // les tokens et vecteurs arrivent dans un ordre quelconque (HashMap) ;
        // premier passage pour dimensionner les postings
        let mut max_token = 0usize;
        for v in iter {
            let mut entries: Vec<(u32, f32)> = v.iter().map(|(&k, &w)| (k, w)).collect();
            entries.sort_unstable_by_key(|&(k, _)| k);
            if let Some(&(k, _)) = entries.last() {
                max_token = max_token.max(k as usize + 1);
            }
            let mut n2 = 0.0f32;
            for &(_, w) in &entries {
                n2 += w * w;
            }
            docs.push(entries);
            norms.push(n2.sqrt());
        }
        postings.resize(max_token, Vec::new());
        // deuxième passage doc croissant : postings en ordre de document
        for (i, entries) in docs.iter().enumerate() {
            for &(k, w) in entries {
                postings[k as usize].push((i as u32, w));
            }
        }
        SparseIndex {
            docs,
            postings,
            norms,
        }
    }

    pub fn len(&self) -> usize {
        self.norms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.norms.is_empty()
    }

    /// Norme L2 d'un document du corpus.
    pub fn norm(&self, doc: u32) -> f32 {
        self.norms[doc as usize]
    }

    /// Graphe kNN du corpus : pour chaque document, ses `k` voisins les plus
    /// similaires (cosinus ≥ `min_sim`, exclusif de lui-même), tri sim desc.
    /// Exact (aucun pruning) — la complexité dépend du nombre de candidats
    /// partageant des tokens, pas de n².
    pub fn knn_graph(&self, k: usize, min_sim: f32) -> Vec<Vec<(u32, f32)>> {
        let n = self.len();
        if k == 0 || n <= 1 {
            return vec![Vec::new(); n];
        }
        // lots de documents : chaque lot réutilise un seul couple de buffers
        // scratch (accumulateur + candidats touchés). Lots assez grands pour
        // amortir l'allocation, assez petits pour nourrir tous les threads.
        let threads = rayon::current_num_threads().max(1);
        let batch = n.div_ceil(threads).max(64);
        let ids: Vec<u32> = (0..n as u32).collect();
        let chunks: Vec<Vec<Vec<(u32, f32)>>> = ids[..]
            .chunks(batch)
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|docs| {
                let mut acc: Vec<f32> = vec![0.0; n];
                let mut touched: Vec<u32> = Vec::new();
                docs.iter()
                    .map(|&doc| self.knn_for_doc(doc, k, min_sim, &mut acc, &mut touched))
                    .collect()
            })
            .collect();
        let mut all: Vec<Vec<(u32, f32)>> = Vec::with_capacity(n);
        for chunk in chunks {
            all.extend(chunk);
        }
        all
    }

    /// kNN d'un document, avec scratch réutilisés entre appels.
    fn knn_for_doc(
        &self,
        doc: u32,
        k: usize,
        min_sim: f32,
        acc: &mut [f32],
        touched: &mut Vec<u32>,
    ) -> Vec<(u32, f32)> {
        let entries = match self.docs.get(doc as usize) {
            Some(e) if !e.is_empty() => e,
            _ => return Vec::new(),
        };
        let ni = self.norms[doc as usize];
        if ni < 1e-9 {
            return Vec::new();
        }
        touched.clear();
        for &(tok, w) in entries {
            for &(j, wj) in &self.postings[tok as usize] {
                if acc[j as usize] == 0.0 {
                    touched.push(j);
                }
                acc[j as usize] += w * wj;
            }
        }
        let mut cands: Vec<(u32, f32)> = Vec::with_capacity(touched.len());
        for &j in touched.iter() {
            if j == doc {
                continue;
            }
            let nj = self.norms[j as usize];
            if nj < 1e-9 {
                continue;
            }
            let sim = acc[j as usize] / (ni * nj);
            if sim >= min_sim {
                cands.push((j, sim));
            }
        }
        cands.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        cands.truncate(k);
        // remet l'accumulateur à zéro pour la prochaine requête du lot
        for &j in touched.iter() {
            acc[j as usize] = 0.0;
        }
        touched.clear();
        cands
    }

    /// Cosinus entre un vecteur ARBITRAIRE (hors corpus : ex. centroïde de
    /// k-means) et chaque document du corpus. Allocation unique, ordre de
    /// parcours déterministe (tokens triés, postings en doc croissant).
    pub fn sims_vs_query(&self, query: &SparseVec) -> Vec<f32> {
        let n = self.len();
        if query.is_empty() {
            return vec![0.0; n];
        }
        let mut out = vec![0.0f32; n];
        let mut q: Vec<(u32, f32)> = query.iter().map(|(&k, &w)| (k, w)).collect();
        q.sort_unstable_by_key(|&(k, _)| k);
        let mut qn2 = 0.0f32;
        for &(tok, w) in &q {
            qn2 += w * w;
            if let Some(list) = self.postings.get(tok as usize) {
                for &(j, wj) in list {
                    out[j as usize] += w * wj;
                }
            }
        }
        let qn = qn2.sqrt();
        if qn < 1e-9 {
            return out;
        }
        for (i, s) in out.iter_mut().enumerate() {
            let nj = self.norms[i];
            *s = if nj < 1e-9 { 0.0 } else { *s / (qn * nj) };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cosine, knn_graph};
    use std::collections::HashMap;

    fn sparse(pairs: &[(u32, f32)]) -> SparseVec {
        pairs.iter().copied().collect::<HashMap<u32, f32>>()
    }

    /// Corpus structuré : 4 blocs thématiques + un peu de vocabulaire commun.
    fn corpus(n: usize) -> Vec<SparseVec> {
        let themes: [&[u32]; 4] = [
            &[10, 11, 12, 13, 14],
            &[20, 21, 22, 23, 24],
            &[30, 31, 32, 33, 34],
            &[40, 41, 42, 43, 44],
        ];
        (0..n)
            .map(|i| {
                let t = &themes[i % 4];
                let mut m = HashMap::new();
                for (j, &tok) in t.iter().enumerate() {
                    m.insert(tok, 1.0 + j as f32 * 0.1);
                }
                m.insert(90 + (i % 5) as u32, 0.5); // bruit partagé
                m
            })
            .collect()
    }

    /// Oracle : l'ancien balayage quadratique (sémantique identique pour
    /// min_sim > 0 : seuls comptent les candidats partageant un token).
    fn knn_bruteforce(vectors: &[SparseVec], k: usize, min_sim: f32) -> Vec<Vec<(u32, f32)>> {
        let n = vectors.len();
        (0..n)
            .map(|i| {
                let mut sims: Vec<(u32, f32)> = (0..n)
                    .filter(|&j| j != i)
                    .map(|j| (j as u32, cosine(&vectors[i], &vectors[j])))
                    .filter(|(_, s)| *s > 0.0 && *s >= min_sim)
                    .collect();
                sims.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(a.0.cmp(&b.0))
                });
                sims.truncate(k);
                sims
            })
            .collect()
    }

    #[test]
    fn knn_index_matche_bruteforce() {
        let v = corpus(60);
        let idx = SparseIndex::build(&v);
        for (k, min_sim) in [(3, 0.1), (8, 0.3), (25, 0.1), (8, 0.9)] {
            let a = idx.knn_graph(k, min_sim);
            let b = knn_bruteforce(&v, k, min_sim);
            for (i, (ra, rb)) in a.iter().zip(&b).enumerate() {
                assert_eq!(
                    ra.len(),
                    rb.len(),
                    "k={k} ms={min_sim} doc {i}: {} vs {} voisins",
                    ra.len(),
                    rb.len()
                );
                for ((ja, sa), (jb, sb)) in ra.iter().zip(rb) {
                    assert_eq!(ja, jb, "k={k} ms={min_sim} doc {i}: voisin différent");
                    assert!(
                        (sa - sb).abs() < 1e-5,
                        "k={k} ms={min_sim} doc {i}: sim {sa} vs {sb}"
                    );
                }
            }
        }
    }

    #[test]
    fn knn_fonction_publique_matche_index() {
        // knn_graph(&v, ...) doit rester équivalent à SparseIndex::build().knn_graph
        let v = corpus(40);
        let a = knn_graph(&v, 6, 0.15);
        let b = SparseIndex::build(&v).knn_graph(6, 0.15);
        assert_eq!(a, b);
    }

    #[test]
    fn knn_deterministe_entre_executions() {
        let v = corpus(50);
        let a = SparseIndex::build(&v).knn_graph(8, 0.1);
        let b = SparseIndex::build(&v).knn_graph(8, 0.1);
        assert_eq!(
            a, b,
            "le graphe doit être bit-à-bit identique entre deux runs"
        );
    }

    #[test]
    fn cas_limites() {
        assert!(SparseIndex::build(&[]).knn_graph(8, 0.1).is_empty());
        let one = vec![sparse(&[(0, 1.0), (2, 2.0)])];
        let g = SparseIndex::build(&one).knn_graph(8, 0.1);
        assert_eq!(g, vec![Vec::new()]);
        // vecteur vide : aucun voinin, même à seuil nul
        let ve = vec![sparse(&[]), sparse(&[(1, 1.0)])];
        let g = SparseIndex::build(&ve).knn_graph(8, 0.0);
        assert!(g.iter().all(|n| n.is_empty()));
        // k = 0 : graphe vide
        let v = corpus(10);
        assert!(
            SparseIndex::build(&v)
                .knn_graph(0, 0.1)
                .iter()
                .all(|n| n.is_empty())
        );
    }

    #[test]
    fn sims_vs_query_matche_cosinus() {
        let v = corpus(30);
        let idx = SparseIndex::build(&v);
        let q = sparse(&[(10, 1.5), (12, 0.7), (91, 1.0)]);
        let sims = idx.sims_vs_query(&q);
        for (i, s) in sims.iter().enumerate() {
            let c = cosine(&q, &v[i]);
            assert!((s - c).abs() < 1e-5, "doc {i}: {s} vs {c}");
        }
        // requête vide → tout à zéro
        assert!(idx.sims_vs_query(&HashMap::new()).iter().all(|&s| s == 0.0));
    }
}
