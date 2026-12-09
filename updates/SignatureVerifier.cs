using System;
using System.IO;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
static class SignatureVerifier {
 static int Main(string[] args) {
  try {
   if(args.Length!=3)return 2;
   if(new FileInfo(args[0]).Length>16000 || new FileInfo(args[1]).Length>65536 || new FileInfo(args[2]).Length>1024)return 2;
   string key=File.ReadAllText(args[0]);
   if(Regex.IsMatch(key,@"<(D|P|Q|DP|DQ|InverseQ)>"))return 2;
   using(var rsa=new RSACryptoServiceProvider()) {
    rsa.PersistKeyInCsp=false;rsa.FromXmlString(key);
    if(rsa.KeySize<3072)return 2;
    return rsa.VerifyData(File.ReadAllBytes(args[1]),"SHA256",File.ReadAllBytes(args[2]))?0:1;
   }
  } catch {return 2;}
 }
}
