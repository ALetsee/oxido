Texture2D t : register(t0);
SamplerState s : register(s0);
struct V { float4 p : SV_Position; float2 u : TEXCOORD0; };
V vs(uint i : SV_VertexID) {
  V o; o.u = float2((i << 1) & 2, i & 2);
  o.p = float4(o.u * float2(2, -2) + float2(-1, 1), 0, 1); return o;
}
float4 ps(V i) : SV_Target {
  uint w, h; t.GetDimensions(w, h);
  return t.Load(int3(i.u * float2(w, h), 0));
}
float4 ps_scaled(V i) : SV_Target { return float4(t.Sample(s, i.u).rgb, 1); }
// De RGB a NV12, BT.709 de rango limitado: primero el brillo y después el color, a la mitad de tamaño.
float ps_y(V i) : SV_Target {
  return dot(t.Sample(s, i.u).rgb, float3(0.2126, 0.7152, 0.0722)) * (219.0 / 255) + 16.0 / 255;
}
float2 ps_uv(V i) : SV_Target {
  // El color va alineado con la columna izquierda de cada pareja: media 1-2-1 centrada en ella.
  float2 left = float2(ddx(i.u.x) * 0.5, 0);
  float3 c = (t.Sample(s, i.u).rgb + t.Sample(s, i.u - left).rgb) * 0.5;
  return float2(dot(c, float3(-0.114572, -0.385428, 0.5)), dot(c, float3(0.5, -0.454153, -0.045847))) * (224.0 / 255) + 128.0 / 255;
}