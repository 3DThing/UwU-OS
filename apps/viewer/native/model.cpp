#include "model.hpp"
#include <algorithm>
#include <assimp/Importer.hpp>
#include <assimp/postprocess.h>
#include <cfloat>
#include <functional>
#include <gdk-pixbuf/gdk-pixbuf.h>
static vec3 to_vec(aiVector3D v) { return {v.x, v.y, v.z}; }
static mat4 matrix(const aiMatrix4x4 &a) {
  return transpose(mat4(a.a1, a.a2, a.a3, a.a4, a.b1, a.b2, a.b3, a.b4, a.c1,
                        a.c2, a.c3, a.c4, a.d1, a.d2, a.d3, a.d4));
}
static Texture decode(const aiScene &scene, const fs::path &dir,
                      std::string name) {
  GdkPixbuf *raw = nullptr;
  if (auto tex = scene.GetEmbeddedTexture(name.c_str())) {
    if (tex->mHeight) {
      Texture t{int(tex->mWidth), int(tex->mHeight), {}};
      for (size_t i = 0; i < size_t(t.w) * t.h; i++) {
        auto c = tex->pcData[i];
        t.data.insert(t.data.end(), {c.r, c.g, c.b, c.a});
      }
      return t;
    }
    auto stream =
        g_memory_input_stream_new_from_data(tex->pcData, tex->mWidth, nullptr);
    raw = gdk_pixbuf_new_from_stream(stream, nullptr, nullptr);
    g_object_unref(stream);
  } else {
    std::replace(name.begin(), name.end(), '\\', '/');
    auto file = fs::weakly_canonical(dir / name);
    auto relative = file.lexically_relative(dir);
    if (relative.empty() || *relative.begin() == ".." ||
        !fs::is_regular_file(file))
      return {};
    raw = gdk_pixbuf_new_from_file(file.c_str(), nullptr);
  }
  if (!raw)
    return {};
  std::unique_ptr<GdkPixbuf, decltype(&g_object_unref)> pix(raw,
                                                            g_object_unref);
  Texture t{gdk_pixbuf_get_width(raw), gdk_pixbuf_get_height(raw), {}};
  int channels = gdk_pixbuf_get_n_channels(raw);
  t.data.resize(size_t(t.w) * t.h * 4);
  for (int y = 0; y < t.h; y++) {
    auto src = gdk_pixbuf_read_pixels(raw) + y * gdk_pixbuf_get_rowstride(raw);
    auto dst = t.data.data() + size_t(y) * t.w * 4;
    if (channels == 4)
      memcpy(dst, src, t.w * 4);
    else
      for (int x = 0; x < t.w; x++, src += 3, dst += 4) {
        memcpy(dst, src, 3);
        dst[3] = 255;
      }
  }
  return t;
}
void Model::import(const fs::path &path) {
  Assimp::Importer reader;
  if (!reader.ReadFile(path.string(),
                       aiProcess_Triangulate | aiProcess_JoinIdenticalVertices |
                           aiProcess_GenSmoothNormals | aiProcess_SortByPType |
                           aiProcess_FlipUVs | aiProcess_ValidateDataStructure |
                           aiProcess_TransformUVCoords))
    throw std::runtime_error(reader.GetErrorString());
  scene.reset(reader.GetOrphanedScene());
  auto &s = *scene;
  if (!s.mRootNode)
    throw std::runtime_error("Нет сцены");
  std::unordered_map<std::string, int> loaded;
  materials.resize(std::max(1u, s.mNumMaterials));
  for (unsigned i = 0; i < s.mNumMaterials; i++) {
    auto &m = materials[i];
    auto src = s.mMaterials[i];
    aiColor4D c;
    aiString name;
    if (src->Get(AI_MATKEY_BASE_COLOR, c) == AI_SUCCESS ||
        src->Get(AI_MATKEY_COLOR_DIFFUSE, c) == AI_SUCCESS)
      m.color = {c.r, c.g, c.b, c.a};
    float opacity;
    if (src->Get(AI_MATKEY_OPACITY, opacity) == AI_SUCCESS)
      m.color.a = opacity;
    if (src->GetTexture(aiTextureType_BASE_COLOR, 0, &name) == AI_SUCCESS ||
        src->GetTexture(aiTextureType_DIFFUSE, 0, &name) == AI_SUCCESS) {
      auto [it, first] = loaded.emplace(name.C_Str(), -1);
      if (first) {
        auto tex = decode(s, path.parent_path(), name.C_Str());
        if (tex.w) {
          it->second = textures.size();
          textures.push_back(std::move(tex));
        }
      }
      m.texture = it->second;
    }
  }
  parts.resize(s.mNumMeshes);
  for (unsigned i = 0; i < s.mNumMeshes; i++) {
    auto &part = parts[i];
    auto m = s.mMeshes[i];
    part.material = m->mMaterialIndex;
    part.vertices.resize(m->mNumVertices);
    for (unsigned j = 0; j < m->mNumVertices; j++) {
      auto &v = part.vertices[j];
      v.p = to_vec(m->mVertices[j]);
      v.n = m->HasNormals() ? to_vec(m->mNormals[j]) : vec3(0, 0, 1);
      if (m->HasTextureCoords(0))
        v.uv = to_vec(m->mTextureCoords[0][j]);
      if (m->HasVertexColors(0)) {
        auto c = m->mColors[0][j];
        v.color = {c.r, c.g, c.b, c.a};
      }
    }
    if (m->mNumFaces) {
      part.width = m->mFaces[0].mNumIndices;
      part.indices.reserve(size_t(m->mNumFaces) * part.width);
      for (unsigned j = 0; j < m->mNumFaces; j++) {
        auto &f = m->mFaces[j];
        part.indices.insert(part.indices.end(), f.mIndices,
                            f.mIndices + f.mNumIndices);
      }
    } else {
      part.width = 1;
      for (unsigned j = 0; j < m->mNumVertices; j++)
        part.indices.push_back(j);
    }
  }
  std::function<void(aiNode *, unsigned)> visit = [&](aiNode *n,
                                                      unsigned parent) {
    unsigned id = nodes.size();
    names[n->mName.C_Str()] = id;
    auto local = matrix(n->mTransformation);
    nodes.push_back({parent, local, id ? nodes[parent].world * local : local});
    for (unsigned j = 0; j < n->mNumMeshes; j++)
      instances.push_back({n->mMeshes[j], id});
    for (unsigned j = 0; j < n->mNumChildren; j++)
      visit(n->mChildren[j], id);
  };
  visit(s.mRootNode, 0);
  for (unsigned i = 0; i < s.mNumAnimations; i++) {
    auto &name = s.mAnimations[i]->mName;
    clips.push_back(name.length ? name.C_Str()
                                : "Анимация " + std::to_string(i + 1));
  }
  if (clips.empty()) {
    scene.reset();
    names.clear();
  }
}
void Model::fit() {
  vec3 lo(FLT_MAX), hi(-FLT_MAX);
  for (auto [id, node] : instances) {
    auto &part = parts.at(id);
    if (part.width == 3)
      triangles += part.indices.size() / 3;
    for (auto &v : part.vertices) {
      vec3 p = nodes[node].world * vec4(v.p, 1);
      lo = glm::min(lo, p);
      hi = glm::max(hi, p);
    }
  }
  center = (lo + hi) * .5f;
  radius = length(hi - lo) * .5f;
  if (!std::isfinite(radius) || radius <= 0)
    throw std::runtime_error("Нет видимой геометрии");
}
template <typename Key, typename Value>
static Value sample(Key *keys, unsigned count, double t, Value fallback) {
  if (!count)
    return fallback;
  auto end = keys + count;
  auto b = std::upper_bound(
      keys, end, t, [](double time, const Key &k) { return time < k.mTime; });
  if (b == keys)
    return keys->mValue;
  auto a = b - 1;
  if (b == end)
    return a->mValue;
  float f = (t - a->mTime) / (b->mTime - a->mTime);
  if constexpr (std::is_same_v<Value, aiQuaternion>) {
    Value result;
    aiQuaternion::Interpolate(result, a->mValue, b->mValue, f);
    return result.Normalize();
  } else
    return a->mValue + (b->mValue - a->mValue) * f;
}
double Model::animate(unsigned clip, double seconds) {
  auto anim = scene->mAnimations[clip];
  double t =
      anim->mDuration > 0
          ? fmod(seconds *
                     (anim->mTicksPerSecond > 0 ? anim->mTicksPerSecond : 25),
                 anim->mDuration)
          : 0;
  for (auto &n : nodes)
    n.world = n.rest;
  for (unsigned i = 0; i < anim->mNumChannels; i++) {
    auto c = anim->mChannels[i];
    auto it = names.find(c->mNodeName.C_Str());
    if (it == names.end())
      continue;
    auto &n = nodes[it->second];
    auto p = sample(c->mPositionKeys, c->mNumPositionKeys, t,
                    aiVector3D(n.rest[3].x, n.rest[3].y, n.rest[3].z));
    auto q = sample(c->mRotationKeys, c->mNumRotationKeys, t, aiQuaternion());
    auto s =
        sample(c->mScalingKeys, c->mNumScalingKeys, t, aiVector3D(1, 1, 1));
    n.world = matrix(aiMatrix4x4(s, q, p));
  }
  for (size_t i = 1; i < nodes.size(); i++)
    nodes[i].world = nodes[nodes[i].parent].world * nodes[i].world;
  return t;
}
extern "C" Model *mesh_load(const char *file, char *error,
                            size_t len) noexcept {
  try {
    auto path = fs::canonical(file);
    if (!fs::is_regular_file(path))
      throw std::runtime_error("Требуется файл модели");
    auto model = std::make_unique<Model>();
    auto ext = path.extension().string();
    for (auto &c : ext)
      c = std::tolower((unsigned char)c);
    if (ext == ".step" || ext == ".stp" || ext == ".p21" || ext == ".iges" ||
        ext == ".igs" || ext == ".brep" || ext == ".rle" || ext == ".bin" ||
        ext == ".wrl" || ext == ".vrml")
      model->cad(path, ext);
    else
      model->import(path);
    model->fit();
    return model.release();
  } catch (const std::exception &e) {
    snprintf(error, len, "%s", e.what());
  } catch (...) {
    snprintf(error, len, "Ошибка чтения модели");
  }
  return nullptr;
}
extern "C" void mesh_free(Model *m) { delete m; }
extern "C" uint64_t mesh_triangles(Model *m) { return m->triangles; }
extern "C" unsigned mesh_textures(Model *m) { return m->textures.size(); }
extern "C" const char *mesh_clip(Model *m, unsigned i) {
  return i < m->clips.size() ? m->clips[i].c_str() : nullptr;
}
