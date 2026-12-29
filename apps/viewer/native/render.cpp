#include "model.hpp"
#include <algorithm>
#include <epoxy/gl.h>
#include <glm/gtc/type_ptr.hpp>
static const char *vertex = R"(
layout(location=0) in vec3 position;
layout(location=1) in vec3 normal;
layout(location=2) in vec2 uv;
layout(location=3) in vec4 color;
uniform mat4 transform;
uniform mat3 normalMatrix;
out vec3 N;
out vec2 UV;
out vec4 tint;
void main(){
 gl_Position=transform*vec4(position,1);
 N=normalMatrix*normal;
 UV=uv;
 tint=color;
})";
static const char *fragment = R"(
in vec3 N;
in vec2 UV;
in vec4 tint;
uniform sampler2D diffuse;
uniform vec4 base;
uniform bool textured;
out vec4 result;
void main(){
 vec4 albedo=base*tint;
 if(textured) albedo*=texture(diffuse,UV);
 if(albedo.a<0.01) discard;
 vec3 n=normalize(N);
 if(!gl_FrontFacing)n=-n;
 float light=0.46+0.54*max(0.,dot(n,normalize(vec3(-0.4,0.65,0.8))));
 float spec=pow(max(0.,dot(n,normalize(vec3(-0.2,0.35,1.)))),40.);
 result=vec4(albedo.rgb*light+vec3(0.13*spec),albedo.a);
})";
struct Buffer {
  GLuint vao = 0, vbo = 0, ebo = 0;
  GLsizei count = 0;
};
struct Renderer {
  GLuint program = 0;
  GLint transform, normal, base, textured;
  std::vector<Buffer> buffers;
  std::vector<GLuint> textures;
  ~Renderer() {
    for (auto b : buffers) {
      glDeleteVertexArrays(1, &b.vao);
      glDeleteBuffers(1, &b.vbo);
      glDeleteBuffers(1, &b.ebo);
    }
    glDeleteTextures(textures.size(), textures.data());
    glDeleteProgram(program);
  }
  void init(Model &model) {
    program = glCreateProgram();
    for (auto kind : {GL_VERTEX_SHADER, GL_FRAGMENT_SHADER}) {
      auto shader = glCreateShader(kind);
      const char *src[] = {epoxy_is_desktop_gl()
                               ? "#version 330 core\n"
                               : "#version 300 es\nprecision highp float;\n",
                           kind == GL_VERTEX_SHADER ? vertex : fragment};
      glShaderSource(shader, 2, src, nullptr);
      glCompileShader(shader);
      glAttachShader(program, shader);
      glDeleteShader(shader);
    }
    glLinkProgram(program);
    GLint ok;
    glGetProgramiv(program, GL_LINK_STATUS, &ok);
    if (!ok) {
      char log[1024];
      glGetProgramInfoLog(program, sizeof(log), nullptr, log);
      throw std::runtime_error(log);
    }
    transform = glGetUniformLocation(program, "transform");
    normal = glGetUniformLocation(program, "normalMatrix");
    base = glGetUniformLocation(program, "base");
    textured = glGetUniformLocation(program, "textured");
    textures.resize(model.textures.size());
    glGenTextures(textures.size(), textures.data());
    glActiveTexture(GL_TEXTURE0);
    for (size_t i = 0; i < textures.size(); ++i) {
      auto &t = model.textures[i];
      glBindTexture(GL_TEXTURE_2D, textures[i]);
      glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, t.w, t.h, 0, GL_RGBA,
                   GL_UNSIGNED_BYTE, t.data.data());
      glGenerateMipmap(GL_TEXTURE_2D);
      std::vector<unsigned char>().swap(t.data);
    }
    buffers.resize(model.parts.size());
    for (size_t i = 0; i < buffers.size(); ++i) {
      auto &part = model.parts[i];
      auto &b = buffers[i];
      b.count = part.indices.size();
      auto mesh = model.scene ? model.scene->mMeshes[i] : nullptr;
      bool dynamic = mesh && (mesh->HasBones() || mesh->mNumAnimMeshes);
      glGenVertexArrays(1, &b.vao);
      glBindVertexArray(b.vao);
      glGenBuffers(1, &b.vbo);
      glBindBuffer(GL_ARRAY_BUFFER, b.vbo);
      glBufferData(GL_ARRAY_BUFFER, part.vertices.size() * sizeof(Vertex),
                   part.vertices.data(),
                   dynamic ? GL_DYNAMIC_DRAW : GL_STATIC_DRAW);
      if (!dynamic)
        std::vector<Vertex>().swap(part.vertices);
      glGenBuffers(1, &b.ebo);
      glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, b.ebo);
      glBufferData(GL_ELEMENT_ARRAY_BUFFER,
                   part.indices.size() * sizeof(unsigned), part.indices.data(),
                   GL_STATIC_DRAW);
      std::vector<unsigned>().swap(part.indices);
      auto attr = [](unsigned i, int count, size_t off) {
        glEnableVertexAttribArray(i);
        glVertexAttribPointer(i, count, GL_FLOAT, GL_FALSE, sizeof(Vertex),
                              reinterpret_cast<void *>(off));
      };
      attr(0, 3, offsetof(Vertex, p));
      attr(1, 3, offsetof(Vertex, n));
      attr(2, 2, offsetof(Vertex, uv));
      attr(3, 4, offsetof(Vertex, color));
    }
    if (glGetError() != GL_NO_ERROR)
      throw std::runtime_error("Недостаточно ресурсов OpenGL");
  }
};
static vec3 convert(aiVector3D a) { return {a.x, a.y, a.z}; }
static void deform(Model &m, Instance inst, unsigned clip, double t,
                   GLuint vbo) {
  auto mesh = m.scene->mMeshes[inst.part];
  if (!mesh->HasBones() && !mesh->mNumAnimMeshes)
    return;
  auto &source = m.parts[inst.part].vertices;
  auto &dst = m.scratch;
  dst = source;
  auto anim = m.scene->mAnimations[clip];
  for (unsigned i = 0; i < anim->mNumMeshChannels; i++) {
    auto channel = anim->mMeshChannels[i];
    if (channel->mName != mesh->mName || !channel->mNumKeys)
      continue;
    auto keys = channel->mKeys;
    auto k = std::upper_bound(
        keys, keys + channel->mNumKeys, t,
        [](double time, const aiMeshKey &key) { return time < key.mTime; });
    unsigned index = (k == keys ? k : k - 1)->mValue;
    if (index >= mesh->mNumAnimMeshes)
      continue;
    auto target = mesh->mAnimMeshes[index];
    if (target->mNumVertices != dst.size())
      continue;
    for (size_t v = 0; v < dst.size(); ++v) {
      if (target->mVertices)
        dst[v].p = convert(target->mVertices[v]);
      if (target->mNormals)
        dst[v].n = convert(target->mNormals[v]);
    }
  }
  for (unsigned i = 0; i < anim->mNumMorphMeshChannels; i++) {
    auto c = anim->mMorphMeshChannels[i];
    if (!c->mNumKeys || c->mName != mesh->mName)
      continue;
    auto first = c->mKeys, last = first + c->mNumKeys - 1;
    auto b = std::lower_bound(
        first, last, t,
        [](const aiMeshMorphKey &k, double time) { return k.mTime < time; });
    auto a = b == first ? first : b - 1;
    float f =
        b == a ? 0 : std::clamp((t - a->mTime) / (b->mTime - a->mTime), 0., 1.);
    for (int side = 0; side < 2; side++) {
      auto k = side ? b : a;
      float factor = side ? f : 1 - f;
      if (!factor)
        continue;
      for (unsigned j = 0; j < k->mNumValuesAndWeights; j++) {
        if (k->mValues[j] >= mesh->mNumAnimMeshes)
          continue;
        auto target = mesh->mAnimMeshes[k->mValues[j]];
        float w = k->mWeights[j] * factor;
        if (!w || target->mNumVertices != dst.size())
          continue;
        for (unsigned v = 0; v < dst.size(); v++) {
          if (target->mVertices)
            dst[v].p += w * (convert(target->mVertices[v]) - source[v].p);
          if (target->mNormals)
            dst[v].n += w * (convert(target->mNormals[v]) - source[v].n);
        }
      }
    }
  }
  if (mesh->HasBones()) {
    auto inv = inverse(m.nodes[inst.node].world);
    auto &skin = m.skin;
    skin.assign(dst.size(), {});
    for (unsigned i = 0; i < mesh->mNumBones; i++) {
      auto bone = mesh->mBones[i];
      auto node = m.names.find(bone->mName.C_Str());
      if (node == m.names.end())
        continue;
      auto joint = inv * m.nodes[node->second].world *
                   transpose(make_mat4(&bone->mOffsetMatrix.a1));
      for (unsigned j = 0; j < bone->mNumWeights; j++) {
        auto w = bone->mWeights[j];
        if (w.mVertexId < dst.size()) {
          auto &v = dst[w.mVertexId];
          auto &sum = skin[w.mVertexId];
          sum.p += vec3(joint * vec4(v.p, 1)) * w.mWeight;
          sum.n += mat3(joint) * v.n * w.mWeight;
          sum.weight += w.mWeight;
        }
      }
    }
    for (size_t i = 0; i < dst.size(); i++) {
      auto &a = skin[i];
      if (a.weight <= 0)
        continue;
      dst[i].p = a.p / a.weight;
      dst[i].n = a.n;
    }
  }
  glBindBuffer(GL_ARRAY_BUFFER, vbo);
  glBufferSubData(GL_ARRAY_BUFFER, 0, dst.size() * sizeof(Vertex), dst.data());
}
extern "C" void mesh_release(Renderer *r) { delete r; }
extern "C" Renderer *mesh_upload(Model *m, char *error, size_t len) noexcept {
  try {
    auto r = std::make_unique<Renderer>();
    r->init(*m);
    return r.release();
  } catch (const std::exception &e) {
    snprintf(error, len, "%s", e.what());
    return nullptr;
  }
}
struct Camera {
  float yaw, pitch, zoom, x, y, width, height, padding;
  unsigned clip;
};
extern "C" bool mesh_draw(Renderer *r, Model *m, const Camera *cam,
                          double seconds, const unsigned char *bg) noexcept
    try {
  glEnable(GL_DEPTH_TEST);
  glEnable(GL_BLEND);
  glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
  glClearColor(bg[0] / 255.f, bg[1] / 255.f, bg[2] / 255.f, 1);
  glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
  glUseProgram(r->program);
  glActiveTexture(GL_TEXTURE0);
  auto &c = *cam;
  float extent =
      c.zoom * std::max(1.f, std::min(c.width, c.height) - 2 * c.padding);
  auto projection =
      translate(mat4(1), vec3(2 * c.x / c.width, -2 * c.y / c.height, 0)) *
      scale(mat4(1),
            vec3(extent / c.width, extent / c.height, -.0625f) / m->radius);
  auto view =
      rotate(rotate(mat4(1), c.pitch, vec3(1, 0, 0)), c.yaw, vec3(0, 1, 0)) *
      translate(mat4(1), -m->center);
  double t = m->scene ? m->animate(c.clip, seconds) : 0;
  for (auto inst : m->instances) {
    auto &part = m->parts[inst.part];
    auto b = r->buffers[inst.part];
    auto &mat = m->materials.at(part.material);
    auto mv = view * m->nodes[inst.node].world;
    glUniformMatrix4fv(r->transform, 1, GL_FALSE, value_ptr(projection * mv));
    glUniformMatrix3fv(r->normal, 1, GL_FALSE,
                       value_ptr(transpose(inverse(mat3(mv)))));
    glUniform4fv(r->base, 1, value_ptr(mat.color));
    glUniform1i(r->textured, mat.texture >= 0);
    if (mat.texture >= 0)
      glBindTexture(GL_TEXTURE_2D, r->textures[mat.texture]);
    glBindVertexArray(b.vao);
    if (m->scene)
      deform(*m, inst, c.clip, t, b.vbo);
    glDrawElements(part.width == 3   ? GL_TRIANGLES
                   : part.width == 2 ? GL_LINES
                                     : GL_POINTS,
                   b.count, GL_UNSIGNED_INT, nullptr);
  }
  glBindVertexArray(0);
  glUseProgram(0);
  glDisable(GL_DEPTH_TEST);
  glDisable(GL_BLEND);
  return true;
} catch (...) {
  return false;
}
